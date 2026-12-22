# 01 · 终端核心深度解析（PTY · VT · Grid · Input · Window）

> 本文是 [ARCHITECTURE.md](../../ARCHITECTURE.md) 第 3、4、6 节“终端核心”的深度展开版。所有结构、常量、状态机与边界行为均直接来自源码，文中链接均指向实际文件与行号（相对 `docs/architecture/`）。

**一句话总结**：Rift 的终端核心是一套面向高吞吐流式输出与低延迟交互设计的“**异步双通道 PTY + 带热路径加速的 VT 状态机 + 16 字节紧凑单元格网格 + 轮询时间预算调度器**”管线。每个 [`Pane`](../../src/window/pane.rs#L231) 持有独立的 [`PtyKind`](../../src/window/pane.rs#L159)（本地 PTY / SSH / 无头 `Inert`）、`vte::Parser` 与 [`Terminal`](../../src/terminal/mod.rs#L101)；本地 [`Pty`](../../src/pty.rs#L146) 用独立的 `pty-reader`（有界 4 MiB 背压通道 + 自管道唤醒 + 缓冲池回收）、`pty-writer`（非阻塞写 + 4 MiB 高水位丢弃，彻底消除 UI 主线程写阻塞死锁）与 `pty-reaper` 线程隔离所有阻塞系统调用；主线程在 `about_to_wait` 内通过 [`WindowManager::process_all_output_with_sink`](../../src/window/manager.rs#L493) 以 8 ms 总预算 / 6 ms 单 Pane 预算轮询解析输出，并在 parser 处于 ground 状态时用 SWAR ASCII 批写入与 `try_fast_sgr` 绕过逐字节状态机；[`Terminal`](../../src/terminal/mod.rs#L101) 将每个 [`Cell`](../../src/terminal/grid.rs#L120) 压缩至 16 字节（稀有属性驻留于带 Clock 淘汰的全局 [`Interner`](../../src/terminal/grid.rs#L571) 及 per-terminal 无锁镜像 `local_extras`），并在其上构建了支持宽字符与内联 TUI 保护的 Reflow、基于 OSC 133/633/7 的语义命令块、零入侵 Shell 注入、Kitty 图像协议以及 xterm / Kitty 双栈键盘编码器。

![Rift 终端核心与双向流控架构](./rift-terminal-core.png)

> 交互版：[rift-terminal-core.html](./rift-terminal-core.html)（Cocoon-AI 风格，浏览器打开可导出 PNG / PDF）。

---

## 0. 模块地图

| 文件 | 职责 | 行数 |
|---|---|---:|
| [pty.rs](../../src/pty.rs) | 本地 PTY：`pty-reader` / `pty-writer` / `pty-reaper` / `pty-killer`、有界背压、4 MiB 输入高水位、自管道关闭、缓冲池回收 | 945 |
| [terminal/mod.rs](../../src/terminal/mod.rs) | `Terminal` 完整状态、字符写入/宽字符/合字簇、滚屏与行池、备用屏切换、`evicted_lines`/`selection_epoch`、带外 APC 扫描 | 1610 |
| [terminal/ansi.rs](../../src/terminal/ansi.rs) | `AnsiHandler` 实现 `vte::Perform`：C0/CSI/ESC/OSC 分发、零分配 `ParamBuf`、DEC 私有模式、SGR（含冒号子参数） | 521 |
| [terminal/fastpath.rs](../../src/terminal/fastpath.rs) | 热路径加速：`print_ascii_run` 批量写行、`try_fast_sgr` 无状态机 SGR 解析、`set_max_scrollback` | 164 |
| [terminal/grid.rs](../../src/terminal/grid.rs) | 16B `Cell`、`Attrs` 位打包、`Grid` 行上界提示 `hi` 与脏行跟踪、带 Clock 回收的全局 `Interner` | 812 |
| [terminal/reflow.rs](../../src/terminal/reflow.rs) | 缩放与软换行重排：`clear_prompt_for_resize`、`frame_top` 内联 TUI 保护、宽字符 spacer、`BlockManager` 行号重映射 | 433 |
| [terminal/semantic.rs](../../src/terminal/semantic.rs) | OSC 133 语义提示、OSC 633;E 精确命令文本、OSC 7/1337 CWD 安全解析、`typed_input` / `pending_command_line` | 718 |
| [terminal/images.rs](../../src/terminal/images.rs) | Kitty 图形协议直接传输（base64 分片）、内置 8-bit 非交错 PNG 解码、防压缩炸弹、`row_mask` 位图与 256 MiB LRU | 1003 |
| [terminal/extras.rs](../../src/terminal/extras.rs) | DEC 2026 同步输出、Kitty 键盘标志栈、标题栈、OSC 8 超链接、OSC 9/777 通知、OSC 4/10/11/12 配色查询、DECRQM/DECSTR | 548 |
| [terminal/tests.rs](../../src/terminal/tests.rs) | 终端核心集成单测（VT、滚屏、重排、宽字符、合字、模式等） | 1212 |
| [input.rs](../../src/input.rs) | `KeyInput` 数据视图、Legacy xterm 与 Kitty 键盘协议双编码器、macOS `OptionAsMeta`、`MouseTracker`（X10/SGR） | 1412 |
| [shell_integration/mod.rs](../../src/shell_integration/mod.rs) | 嵌入脚本原子落盘与缓存、`Shell::detect`、`build_shell_command`（Zsh/Bash/Fish 零入侵注入） | 214 |
| [shell_integration/zsh/](../../src/shell_integration/zsh/rift-integration.zsh) | Zsh `.zshenv` 引导（28 行）+ `rift-integration.zsh` 延迟 precmd/preexec/chpwd/zle-line-init 钩子（109 行） | 137 |
| [shell_integration/bash/rift.bash](../../src/shell_integration/bash/rift.bash) | Bash `--rcfile` 引导、login profile 模拟、`PROMPT_COMMAND` 首尾包裹、`PS0` / `DEBUG` trap | 123 |
| [shell_integration/fish/rift.fish](../../src/shell_integration/fish/rift.fish) | Fish `--init-command` 注入、`fish_preexec` 发 633;E、Fish < 4 回退发射 OSC 133/7 | 56 |
| [window/mod.rs](../../src/window/mod.rs) | 窗口子系统模块导出 | 9 |
| [window/manager.rs](../../src/window/manager.rs) | `WindowManager`：跨窗口 `pane_id` 命名空间、标签页管理、Round-Robin 输出解析调度、惰性非活动标签页缩放 | 1032 |
| [window/tab.rs](../../src/window/tab.rs) | `Tab` 与泛型二叉分屏树 `PaneNode<T>`、边距/分隔线缩进、最小尺寸钳制、方向邻域查找、关闭焦点吸收 | 1477 |
| [window/pane.rs](../../src/window/pane.rs) | `Pane`、`PtyKind`、`FeedHandler` + SWAR ASCII 扫描、`carry` 断点续解析、`PaneActivity` 回显过滤 | 720 |
| [window/selection.rs](../../src/window/selection.rs) | 绝对坐标 `Selection`（Char/Word/Line/Block）、`sync_terminal` 淘汰/epoch 同步、视觉 `row_span` 与文本提取 | 1381 |

> 合计约 14.5k 行（其中约 1/3 为 `#[cfg(test)]` 回归测试与属性/黄金序列测试）。此外，OSC 133 命令块状态机核心 [`BlockManager`](../../src/tools/blocks.rs#L21) 位于 [tools/blocks.rs](../../src/tools/blocks.rs)（594 行），被 [`Terminal::blocks`](../../src/terminal/mod.rs#L161) 直接持有。

---

## 1. 全景：字节从子进程到屏幕单元格的生命周期

在深入各子模块之前，先看清一个字节从 shell / TUI 子进程写出，一直到落入 [`Grid`](../../src/terminal/grid.rs#L352) 单元格并被渲染器消费的完整闭环，以及反向的键盘输入字节流。

```mermaid
flowchart LR
    subgraph Child["子进程 (Shell / TUI / Agent)"]
        Proc["write(stdout/stderr)"]
        Stdin["read(stdin)"]
    end

    subgraph Kernel["OS 内核 PTY"]
        Slave["PTY slave fd"]
        Master["PTY master fd (O_NONBLOCK)"]
        Proc --> Slave --> Master
        Master --> Slave --> Stdin
    end

    subgraph PtyThreads["后台线程 (pty.rs)"]
        Reader["pty-reader<br/>poll(master, shut_rx, -1)<br/>8KB..64KB 缓冲池"]
        Writer["pty-writer<br/>poll(POLLOUT, shut_rx)<br/>顺序写 master"]
        Reaper["pty-reaper<br/>child.wait() + 120ms 延迟"]
    end

    subgraph Channels["跨线程通道"]
        OutCh["sync_channel (64 × 64KB ≈ 4MB)<br/>背压限流"]
        PoolCh["pool_tx/pool_rx (64 槽)<br/>零分配归还"]
        InCh["mpsc::channel<br/>pending_input <= 4MB"]
        Wake["wake_pending 合并唤醒<br/>EventLoopProxy::send_event"]
    end

    subgraph UI["UI 主线程 (winit about_to_wait)"]
        WM["WindowManager<br/>Round-Robin (8ms 总预算)"]
        Pane["Pane::process_output_budget<br/>6ms 预算 + carry 断点"]
        Fast["feed_into 热路径<br/>SWAR ASCII / 直通 C0 / Fast SGR"]
        VTE["vte::Parser -> AnsiHandler<br/>+ 并行 ApcScan"]
        Term["Terminal<br/>Grid (16B Cell) + Scrollback + Blocks + Images"]
        Resp["response_queue -> flush_responses"]
        Enc["input.rs::encode<br/>Legacy xterm / Kitty CSI u"]
    end

    Master --> Reader
    Reader --> OutCh --> Pane
    Reader -. "首次入队" .-> Wake -.-> WM
    Pane -. "return_buf" .-> PoolCh -.-> Reader
    Reaper -. "exit_status" .-> Pane
    WM --> Pane --> Fast
    Fast -- "ground 命中" --> Term
    Fast -- "复杂序列" --> VTE --> Term
    Term --> Resp --> InCh
    Enc --> InCh --> Writer --> Master
```

这条数据通路背后有四个贯穿全系统的设计约束：

1. **所有可变状态归 UI 主线程单写**：`WindowManager`、`Pane`、`vte::Parser`、`Terminal`、`Grid` 全部只在 winit 主线程访问，无需对 `Terminal` 或 `Grid` 加互斥锁；后台线程只通过字节通道与少量原子标志交互。
2. **双向内存有界**：输出端用有界 `sync_channel(64)`（最坏约 4 MiB/Pane）把背压反向传导至内核 tty 缓冲区，让 `yes` 或 `cat big.log` 在子进程自己的 `write()` 处自然限速；输入端用 [`INPUT_HIGH_WATER`](../../src/pty.rs#L62)（4 MiB）对称封顶，防止子进程停读 stdin（如按了 `Ctrl+S`）导致内存无限膨胀。
3. **解析预算与渲染节流解耦**：`WindowManager` 每次事件循环最多花 8 ms 解析，剩余字节留在 `carry` 并标记 `backlog = true`，事件循环切换为 `ControlFlow::Poll` 立即续跑；而重绘频率由 [lifecycle.rs](../../src/app/lifecycle.rs#L1201) 的 `PTY_FRAME_INTERVAL`（8 ms，约 120 Hz）独立节流，保证刷屏时既不卡键鼠也不浪费 GPU/CPU 渲染中间态。
4. **零空闲轮询**：空闲 Pane 的 `pty-reader` 睡眠在 `poll(..., -1)` 上，主线程睡眠在 winit `WaitUntil` / 无限等待上，只有真正有新数据或退出事件时才经合并后的 `waker` 唤醒。

---

## 2. 本地 PTY 引擎：`src/pty.rs`

[`Pty`](../../src/pty.rs#L146) 封装了 `portable_pty` 创建的原生 PTY，但绕过了 `portable_pty` 默认的阻塞读写包装，直接用 `dup_cloexec` 复制出读/写两个独立 `FD_CLOEXEC` 文件描述符并将 master 置为 `O_NONBLOCK`（[pty.rs](../../src/pty.rs#L277-L285)）。

### 2.1 三线程模型、背压流控与死锁规避

Rift 曾在 2026-11-07 遭遇过一次长达 178 秒的“不可退出卡死”事故（详见 [pty.rs](../../src/pty.rs#L13-L20) 与回归测试 [`write_returns_promptly_when_child_never_reads`](../../src/pty.rs#L732)）。根因在于经典的双工环路死锁：

- 此前 `Pty::write()` 在 **UI 主线程**直接调用阻塞 `write_all` 写 master fd；
- 当子进程因 `Ctrl+S`（XOFF）或自身输出阻塞而停止读取 stdin 时，规范模式（canonical mode）下含换行符的输入在约 1 MiB 内即填满内核 tty 读队列，主线程随后卡死在内核 `write()`；
- 而 UI 主线程恰好又是输出通道的**唯一消费者**——主线程一卡住，输出停止排空 → `sync_channel` 填满 → `pty-reader` 阻塞 → 内核输出缓冲满 → 子进程永远卡在 `write(stdout)` 无法回来读 stdin，且退出事件也归主线程处理，整个应用彻底锁死。

解决方案是**读写完全异步解耦**：所有输入写入经 `mpsc::channel` 交给专用 `pty-writer` 线程，主线程 [`Pty::write`](../../src/pty.rs#L592) 永远只做原子高水位检查与入队。

```mermaid
sequenceDiagram
    participant UI as UI 主线程
    participant W as pty-writer 线程
    participant K as 内核 PTY (master/slave)
    participant C as 子进程 (Shell)
    participant R as pty-reader 线程
    participant Pipe as shutdown self-pipe

    Note over UI,R: 1. 高吞吐输出背压 + 缓冲池回收
    C->>K: write(stdout) 大量数据
    R->>K: poll([master POLLIN, shut_rx], -1)
    K-->>R: POLLIN 就绪
    R->>K: read(buf) (8KB -> 翻倍增长至 64KB)
    alt n >= 256B (POOL_MIN_SEND)
        R->>R: 从 pool_rx 取复用 Vec，swap 零拷贝送出
    else n < 256B
        R->>R: buf[..n].to_vec() 避免小键击占大缓冲
    end
    R->>UI: sync_channel.send(chunk) [容量 64 块 ≈ 4MB]
    Note right of R: 若通道满则阻塞 reader -> 填满内核 tty -> 限流子进程
    alt wake_pending.swap(true) == false
        R-->>UI: waker() 合并唤醒 EventLoop
    end
    UI->>UI: try_read() 取出并解析
    UI-->>R: return_buf(buf) -> pool_tx.try_send (cap >= 4KB)

    Note over UI,W: 2. 永不阻塞主线程的输入写入与高水位保护
    UI->>UI: Pty::write(data) 按 64KB 分片
    alt pending_input >= 4MB (INPUT_HIGH_WATER)
        UI->>UI: 丢弃尾部 + flag_write_error() (置原子标记 + Toast)
    else 未超水位
        UI->>W: pending_input += len, input_tx.send(chunk)
        W->>K: non-blocking write()
        alt WouldBlock (Ctrl+S / 子进程停读)
            W->>K: poll([wfd POLLOUT, wshut_fd POLLIN], -1)
        else Ok(n)
            W->>W: pending_input -= n
        end
    end

    Note over UI,Pipe: 3. Drop 与自管道 <1ms 退出 (即使孤儿进程持有 slave)
    UI->>C: hangup(): killpg(fg_pgid, SIGHUP) + killpg(pid, SIGHUP)
    UI->>Pipe: shutdown.store(true) + write(shutdown_tx, [1])
    Pipe-->>R: POLLIN 唤醒 poll(-1)，立刻退出循环并 drop(tx)
    Pipe-->>W: POLLIN 唤醒 poll(-1)，立刻退出并释放 dup master fd
```

### 2.2 关键实现细节与设计权衡

- **自管道（Self-Pipe）为何不可替代**：当用户在终端启动后台任务（`cmd &`）或守护进程后关闭 Pane，即使 shell 进程退出，孤儿进程仍持有 PTY slave fd，导致 master 永远收不到 `EOF` / `EIO`。若 `pty-reader` 阻塞在普通 `read()` 上，每关闭一个此类 Pane 就会永久泄漏 1 个线程 + 1 组 fd，直到进程撞上 `EMFILE`。Rift 用 [`make_shutdown_pipe`](../../src/pty.rs#L81) 创建非阻塞 `FD_CLOEXEC` 管道，并 `dup_cloexec` 一份读端给 `pty-writer`（[pty.rs](../../src/pty.rs#L284)），使读写双线程在 `poll(..., -1)` 中零轮询休眠，又能在 `Drop` 写入 1 字节后 1 ms 内同步退出（回归测试 [`self_pipe_wakes_reader_promptly_on_drop`](../../src/pty.rs#L815) 与 [`writer_thread_exits_promptly_on_drop_when_blocked_on_unread_stdin`](../../src/pty.rs#L894)）。
- **自适应读缓冲与零分配回收**：`pty-reader` 初始分配 `INITIAL_READ_BUF = 8 KiB`（贴合 macOS 1 KiB PTY 单次读并留在 L1 Cache），每当读满 `n == buf.len()` 时翻倍增长直至 `READ_CHUNK = 64 KiB`（[pty.rs](../../src/pty.rs#L361-L363)）。只有 `n >= POOL_MIN_SEND`（256 B）才直接移交整块 `Vec` 并由主线程经 [`Pty::return_buf`](../../src/pty.rs#L609) 归还给 `pool_tx`，避免单字节交互回显浪费 64 KiB 缓冲；同时 256 B 的阈值足够低，让 macOS 上 1 KiB 块刷屏也能享受零分配复用。
- **`wake_pending` 的无丢失重装协议**：`pty-reader` 用 `wake_pending.swap(true, AcqRel)` 合并刷屏期间的冗余唤醒事件；主线程 [`Pty::try_read`](../../src/pty.rs#L530-L541) 在首次 `try_recv()` 返回 `Empty` 时，**先** `wake_pending.store(false, Release)`，**再**做第二次 `try_recv()`。这个经典的“先清标志再复查”顺序保证不会在 `Empty` 与清标志的窗口内丢失新到数据且没人再发唤醒。
- **优雅退出、孤儿防僵尸与防 PID 复用误杀**：
  - `pty-reaper` 线程独占 `Child` 并阻塞在 `child.wait()`（[pty.rs](../../src/pty.rs#L469-L478)），退出后立刻设 `state.reaped = true`（表示内核 PID 已回收释放），随后休眠 `EXIT_PUBLISH_DELAY = 120 ms` 再发布 `state.code`，确保 `pty-reader` 有时间把子进程临终前的最后一批输出排空，使 `[process exited N]` 永远出现在真实输出之后。
  - [`Pty::hangup`](../../src/pty.rs#L546-L581) 通过 `hung_up: AtomicBool` 保证幂等，同时向 `tcgetpgrp` 前台进程组（`foreground_pgid()`）和 shell 会话首进程组（`pid`）发 `SIGHUP`，并拉起 `pty-killer` 线程在 `KILL_GRACE = 2 s` 后检查 `!state.reaped.load(Acquire)` 才升级为 `SIGKILL`——绝不向已被内核回收复用的 PID 发信号。
- **健壮降级**：[`Pty::spawn_with_fallback`](../../src/pty.rs#L214) 在用户 `$SHELL` 配置失效或文件被删时自动回退 `/bin/sh`；若连回退也失败（如 `EMFILE`），[`Pane::new_in`](../../src/window/pane.rs#L289-L315) 会降级为 `PtyKind::Inert` 并打印红色错误横幅，绝不 panic 拖垮已有标签页。

---

## 3. VT 解析管线与热路径加速：`pane.rs` + `ansi.rs` + `fastpath.rs`

### 3.1 `FeedHandler` 与三路 Fastpath 分发

标准 `vte::Parser` 是一个按字节驱动的 Paul Williams 状态机，每字节都要查表并回调 `Perform`。在 `cat` 大文件、编译日志或彩色 `ls` 刷屏场景下，95% 以上的字节是连续可打印 ASCII、基础 C0 控制符（`\r\n\t\b`）和普通 SGR 颜色序列（`ESC [ ... m`）。

Rift 在 [`window/pane.rs::feed_into`](../../src/window/pane.rs#L110-L157) 构建了一层**等价性可证明的旁路加速器**，核心机制是 [`FeedHandler`](../../src/window/pane.rs#L37-L72) 维护的 `ground: bool` 标志：只有当 `vte` 刚刚完成一次 ASCII `print`、`csi_dispatch` 或 `esc_dispatch`（且 `apc_scan` 处于 `Idle`）时，才能确定 `vte::Parser` 处于 Ground 状态，从而安全启用三条快速通道。

```mermaid
flowchart TD
    In(["字节切片 data[i..n]"]) --> Gr{"ground == true?"}

    Gr -- "是 (已知 vte 在 Ground<br/>且 ApcScan::Idle)" --> B{"检查 data[i]"}
    B -- "0x20..=0x7e<br/>且 ascii_fast_ok()" --> SWAR["SWAR u64 扫描 8 字节/轮<br/>scan_printable_ascii()"]
    SWAR --> Bulk["Terminal::print_ascii_run()<br/>提升 pen_extra 模板批量写入<br/>单次 grid.raise()"]
    Bulk --> Next["i += run_len (保持 ground=true)"]

    B -- "0x07..=0x0d<br/>(BEL/BS/HT/LF/VT/FF/CR)" --> Exec["直接 AnsiHandler::execute(b)<br/>跳过 vte 状态机"]
    Exec --> Next1["i += 1 (保持 ground=true)"]

    B -- "0x1b (ESC)" --> SGR{"try_fast_sgr(&data[i..])"}
    SGR -- "Some(len)<br/>纯 ESC [ 0-9 ; : m" --> ApplySGR["apply_sgr_groups()<br/>零堆分配直接更新 pen"]
    ApplySGR --> Next2["i += len (保持 ground=true)"]
    SGR -- "None (非 SGR / 超 4 位 / 超 32 参)" --> Slow

    B -- "其他字节 / UTF-8 /<br/>LineDrawing / InsertMode" --> Slow
    Gr -- "否" --> Slow

    subgraph SlowPath["标准逐字节路径"]
        Slow["取单字节 byte; h.ground = false"] --> ApcCheck{"byte == 0x1b<br/>或 apc_active()?"}
        ApcCheck -- 是 --> ApcFeed["Terminal::feed_apc_byte(byte)<br/>带外识别 Kitty 图形"]
        ApcCheck -- 否 --> VteAdv
        ApcFeed --> VteAdv["vte::Parser::advance(&mut h, byte)"]
        VteAdv --> UpdateGr["ground = h.ground<br/>(ASCII print / CSI / ESC 后复原)"]
    end

    Next --> Loop{"i < n?"}
    Next1 --> Loop
    Next2 --> Loop
    UpdateGr --> Loop
    Loop -- 是 --> Gr
    Loop -- 否 --> Done(["块解析完成"])
```

为什么这三条热路径既快又绝对安全？

1. **SWAR 8 字节无分支 ASCII 扫描**（[`scan_printable_ascii`](../../src/window/pane.rs#L83-L107)）：把 8 个连续字节装入一个 `u64` 字 `w`，用三条位运算同时检验所有 8 个通道是否满足 `0x20 <= b <= 0x7e`：
   - `(w & 0x8080...) == 0` 保证每字节 `<= 0x7f`（且避免后续加法产生跨通道进位）；
   - `((w + 0x6060...) ^ 0x8080...) & 0x8080... == 0` 保证每字节 `>= 0x20`；
   - `(w + 0x0101...) & 0x8080... == 0` 排除 `0x7f`（DEL）。
   任意一字节不满足即跳出并由尾部标量循环定位精确边界。
2. **批量行写入**（[`print_ascii_run`](../../src/terminal/fastpath.rs#L28-L92)）：预先检查 `ascii_fast_ok()`（要求 `cols > 0`、`!insert_mode`、当前激活字符集不是 `Charset::LineDrawing`），把 `pen_extra()` 和模板 `Cell::with_pen` 提到循环外；按当前行剩余列宽 `room = cols - col` 整段切分写入；仅在段首/段尾各做一次宽字符孤儿修复（若覆写了某宽字符的右半 `'\0'` 则清空其左半，若覆写了左半则把紧随其后的 `'\0'` 改为空格），每行只调一次 `grid.raise(r, after)`。
3. **快速 SGR 解析**（[`try_fast_sgr`](../../src/terminal/fastpath.rs#L99-L147)）：精确复刻 `vte::Params` 的 32 值栈数组布局与 `;`（分组）/ `:`（子参数，如 `38:2::r:g:b`、`4:3` 波浪下划线）语义，然后调用与 `AnsiHandler` **完全共享**的 [`apply_sgr_groups`](../../src/terminal/ansi.rs#L409)。遇到超 4 位数字、超 32 参数或任何非预期字节时立刻返回 `None` 零副作用回退到 `vte::Parser`。
4. **模糊测试等价性证明**：[pane.rs](../../src/window/pane.rs#L521-L643) 包含两条随机 Fuzz 回归测试（`ascii_fast_path_matches_per_byte_parse` 与 `sgr_and_scroll_fast_paths_match_per_byte_parse_exactly`），在多种窄/宽尺寸和随机切片边界下对比热路径与逐字节参考路径的**每一个单元格、属性、滚动区与光标**，断言完全一致。

### 3.2 CSI / ESC / OSC / DCS 分发与带外 APC 扫描

[`AnsiHandler`](../../src/terminal/ansi.rs#L5) 实现了 `vte::Perform`：

- **CSI 零堆分配分发**（[`csi_dispatch`](../../src/terminal/ansi.rs#L72-L231)）：SGR (`m`) 最频繁，跳过 `ParamBuf` 直接走 `apply_sgr`；其余 CSI 用栈上固定 `[u16; 32]` 的 [`ParamBuf`](../../src/terminal/ansi.rs#L24) 收集首参数，分发光标移动、擦除/插删、DEC 模式（`?h`/`?l`）、DECRQM（`?$p` / `$p`）、DECSTR（`!p`）、设备属性（DA1 报 VT220 `\x1b[?62;22c`，DA2 `\x1b[>0;0;0c`，XTVERSION `\x1bP>|Rift <ver>\x1b\\`）、DECSCUSR 光标形状、Kitty 键盘栈（`>u`/`<u`/`=u`/`?u`）与窗口操作（`22/23t` 标题栈、`18t` 尺寸汇报）。每次 CSI 完成后调用 `note_sync_cursor()` 记录 DEC 2026 同步更新触及的最高行。
- **ESC 分发**（[`esc_dispatch`](../../src/terminal/ansi.rs#L233-L282)）：支持 G0/G1 字符集切换（`ESC ( 0` 盒绘线字符集 `Charset::LineDrawing` / `ESC ( B` ASCII）、`DECALN`（`ESC # 8` 满屏填 `'E'`）、`DECSC`/`DECRC`（`ESC 7`/`8`）、`DECKPAM`/`DECKPNM`（`ESC =`/`>`）、`IND`/`NEL`/`HTS`/`RI`/`RIS`。
- **OSC 分发**（[`osc_dispatch`](../../src/terminal/ansi.rs#L284-L337)）：处理 `0`/`1`/`2`（窗口/图标标题，注意用 `params[1..].join(&b';')` 防御标题中自带分号）、`52`（剪贴板读写，受 `[security] osc52` 策略与 `OSC52_MAX_B64` 长度门控，详见 [`ClipboardRequest`](../../src/terminal/mod.rs#L78)）、`133` / `633` / `7` / `1337`（语义与 CWD），其余交由 [`handle_osc_extra`](../../src/terminal/extras.rs#L337)（OSC 4/104 调色板覆写、OSC 10/11/12 主题色查询、OSC 8 超链接、OSC 9/777 通知）。
- **DCS 与带外 APC 扫描**：`vte::Perform` 的 `hook`/`put`/`unhook` 目前为空实现（[ansi.rs](../../src/terminal/ansi.rs#L339-L341)）；而 Kitty 图形协议承载在 APC 字符串（`ESC _ G ... ST`）内，`vte` 状态机对 SOS/PM/APC 静默丢弃且**没有**对应的 `Perform` 回调。因此 `Terminal` 在字节进入 `vte` 之前并行运行一个轻量 4 状态机 [`ApcScan`](../../src/terminal/mod.rs#L94)（[`feed_apc_byte`](../../src/terminal/mod.rs#L1522-L1578)）。

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Esc : 0x1b (ESC)
    Esc --> Apc : '_' (0x5f)<br/>清空 apc_buffer
    Esc --> Esc : 0x1b (允许 ESC ESC _)
    Esc --> Idle : 其他字节

    Apc --> ApcEsc : 0x1b (ESC)
    Apc --> Idle : 0x07 (BEL 宽松终止)<br/>dispatch_apc()
    Apc --> Apc : 普通字节<br/>len < 64MB 时追加
    Apc --> Idle : 0x18 (CAN) / 0x1a (SUB)<br/>立即中止并清空缓冲

    ApcEsc --> Idle : '\\' (0x5c, 合法 ST)<br/>dispatch_apc()
    ApcEsc --> Apc : '_' (未终止 APC 后直接起新 APC)<br/>清空缓冲
    ApcEsc --> ApcEsc : 0x1b (连续 ESC)
    ApcEsc --> Idle : 其他字节 / CAN / SUB<br/>放弃本次 APC
```

注意两个防 OOM 细节：单次 APC 载荷硬顶 `MAX_APC_LEN = 64 MiB`；且 [`clear_apc_buffer`](../../src/terminal/mod.rs#L1580-L1586) 在清理后会 `shrink_to(64 KiB)`，防止展示过一张大图后每个 Pane 永久占着几十 MB 空缓冲。

---

## 4. `Grid` / `Cell` / `Interner` 内存模型与脏区跟踪

终端模拟器 90% 的内存与 L2/L3 Cache 带宽消耗都在单元格数组上。Rift 通过“**16 字节固定宽 `Cell` + 全局 Clock 驻留表 + per-terminal 无锁镜像 + 行尾裁剪提示**”四层组合同时兼顾了紧凑性、渲染无锁读取与零内存泄漏。

```mermaid
classDiagram
    class Terminal {
        +grid: Grid
        -alt_grid: Grid
        +scrollback: VecDeque~Vec_Cell~
        -row_pool: Vec~Vec~Vec_Cell~~
        -pen_x: u16
        -pen_recycle_gen: u64
        +local_extras: HashMap~u16, Extra~
        -local_extras_gen: u64
        -scroll_delta: i32
        -scroll_shift_valid: bool
        +cell_extra(cell) ExtraRef
        +pen_extra() u16
        +content_gen() u64
    }

    class Grid {
        +rows: Vec~Vec_Cell~
        +hi: Vec~u16~
        +dirty: bool
        +dirty_rows: Vec~bool~
        +content_gen: u64
        +raise(r, end)
        +fill_row(r, blank)
        +refresh_hints()
        +mark_row_dirty(r)
    }

    class Cell {
        <<16 bytes, Copy>>
        +c: char
        +fg: Color
        +bg: Color
        -flags: u16
        -x: u16
        +is_default_blank() bool
        +wrap() bool
        +is_spacer() bool
        +extra_id() u16
    }

    class Attrs {
        +bold: bool
        +dim: bool
        +italic: bool
        +underline: bool
        +underline_style: UnderlineStyle
        +underline_color: Option~Color~
        +bits() u16
        +from_bits(f) Attrs
    }

    class GlobalInterner {
        <<OnceLock singleton>>
        +lock: RwLock~Interner~
        +referenced: Arc~AtomicU64_1024~
        +recycle_gen: Arc~AtomicU64~
    }

    class Interner {
        -items: Vec~Extra~
        -buckets: HashMap~u64, Vec_u16~
        -clock: u16
        +find(h, cluster, link, packed) Option~u16~
        +pick_victim() u16
        +insert_or_recycle(...) u16
    }

    class Extra {
        +cluster: String
        +link: u16
        +ulc: Option~Color~
        +ulc_packed: u32
    }

    Terminal "1" *-- "2" Grid : grid / alt_grid
    Grid "1" *-- "*" Cell : rows[r][c]
    Terminal "1" *-- "*" Extra : local_extras mirror
    Cell ..> GlobalInterner : x (u16 id, 0=空)
    Cell ..> Attrs : flags 位打包互转
    GlobalInterner "1" *-- "1" Interner
    Interner "1" *-- "1..65536" Extra : slot 0 占位
```

### 4.1 16 字节 `Cell` 的位布局

[`Cell`](../../src/terminal/grid.rs#L120-L129) 严格实现 `Copy`，仅 16 字节（[extras.rs](../../src/terminal/extras.rs#L547) 有编译期静态断言保障尺寸不膨胀）：

| 字段 | 类型 | 字节 | 语义 |
|---|---|---:|---|
| `c` | `char` | 4 | 字素簇基字符；`'\0'` 表示宽字符右半占位（`!is_spacer()`）或行尾宽字符折行留白（`is_spacer()`） |
| `fg` / `bg` | `Color` | 4 + 4 | `Default` / `Indexed(u8)` / `Rgb(u8, u8, u8)` |
| `flags` | `u16` | 2 | bit `0..=8`：bold / dim / italic / underline / reverse / hidden / strike / overline / blink；bit `9..=11`：3-bit `UnderlineStyle`（6 种下划线）；bit `12`：`F_WRAP`（仅行末格有效，标记软换行）；bit `13`：`F_SPACER`（行尾宽字符垫片） |
| `x` | `u16` | 2 | 驻留三元组 `(cluster, link, underline_color)` 的 ID，`0` 表示无任何扩展属性 |

判断默认空白格的 [`Cell::non_default_bits`](../../src/terminal/grid.rs#L172-L178) 采用完全无分支位或，将 `c ^ 0x20`、`flags << 32`、`x << 48` 以及 `fg/bg != Default` 合并为单个 `u64`，让行尾扫描 [`trimmed_len`](../../src/terminal/grid.rs#L324) 在滚动路径上极快。

### 4.2 全局 `Interner` 与无锁镜像 `local_extras`

合字簇（combining marks / Emoji ZWJ / 肤色 / 国旗区域指示符）、OSC 8 超链接 ID 和 SGR 58 下划线颜色在 99% 的单元格上都为空，因此不能塞进 `Cell`。Rift 的两级设计非常巧妙：

1. **进程级 [`GlobalInterner`](../../src/terminal/grid.rs#L712)**：
   - 读写分离锁 `RwLock<Interner>` + 零分配 `FxHash` 桶索引（[`extra_hash`](../../src/terminal/grid.rs#L584)），命中查询只持读锁且不分配 `Box<str>`。
   - 最多 65,535 个非零槽位（`1..=u16::MAX`）。一旦满槽，启动 **Clock（二次机会 LRU）淘汰**（[`pick_victim`](../../src/terminal/grid.rs#L670)）：每个槽位对应 `referenced: Arc<[AtomicU64; 1024]>`（仅 8 KiB）中的 1 bit，读取时无锁 `fetch_or` 置 1；新插入条目冷启动（ref=0），使得一次性刷屏的垃圾超链接可 O(1) 立即淘汰而保留活跃条目。每次发生回收，原子递增 `recycle_gen`。
2. **终端级无锁镜像 [`Terminal::local_extras`](../../src/terminal/mod.rs#L214)**：
   - 渲染器遍历满屏单元格时，若每个带 `x != 0` 的格都去抢全局 `RwLock`，既慢又有锁开销。因此 `Terminal` 自己镜像一份 `HashMap<u16, Extra>` 及版本号 `local_extras_gen`。
   - [`Terminal::cell_extra`](../../src/terminal/mod.rs#L411-L439) 只需一次原子读取 `extra_recycle_gen()`：只要等于 `local_extras_gen`（正常会话中永远为 0），直接零锁零分配借出 [`ExtraRef<'_>`](../../src/terminal/grid.rs#L549)，并调用无锁 [`touch_extra_slot`](../../src/terminal/grid.rs#L743) 保持全局 Clock 热度；若全局发生过回收，自动回退校验并由 [`refresh_local_extras_if_recycled`](../../src/terminal/mod.rs#L334) 刷新镜像。
   - 当前画笔属性由 `pen_x` / `pen_link` / `pen_ulc` / `pen_recycle_gen` 缓存（[`pen_extra`](../../src/terminal/mod.rs#L369)），连续写入同样式字符无需重复哈希查询。

### 4.3 `Grid` 提示上界 `hi`、增量脏区与纯滚屏位移

[`Grid`](../../src/terminal/grid.rs#L352-L358) 通过封装可变访问来维护三项增量渲染/滚屏元数据：

- **`hi: Vec<u16>`**：记录每行“可能非空白列的上界”（`>= hi[r]` 的所有单元格保证为默认空白）。`scroll_up` 归档顶部行时只需扫描 `rows[bottom][..hi]`，清空新底行也只需 `fill` 前 `hi` 列（[terminal/mod.rs](../../src/terminal/mod.rs#L1201-L1225)），在 200 列宽屏下跑短日志时节省大量内存写带宽。
- **`DerefMut` 安全阀**：[`Grid`](../../src/terminal/grid.rs#L489-L497) 允许外部通过 `Deref` 免费只读访问；但任何未走受控 helper（`raise` / `fill_row` / `fill_span`）的 `DerefMut` 都会自动置 `dirty = true` 并 `mark_all_dirty()`，后续 `refresh_hints()` 再懒重建 `hi`，杜绝提示失真。
- **`content_gen()` 与 `scroll_delta`**：[`Terminal::content_gen`](../../src/terminal/mod.rs#L535-L550) 把 `grid.content_gen`、`scroll_gen`、光标位置/可见性/样式、反显、alt 屏、调色板代数、`scroll_offset`、图片代数混合为单个 `u64`，让渲染器 O(1) 跳过静止 Pane；而全屏纯滚屏会累积 `scroll_delta`（局部滚动区、清屏、缩放或视口翻页则调用 `invalidate_scroll_shift()` 使其失效），供 CPU 渲染器 memmove 像素或 GPU 渲染器轮转行槽。

---

## 5. 备用屏、回滚缓冲区淘汰与行缓冲池

```mermaid
flowchart TD
    subgraph ScrollUp["主屏全屏/区域滚屏 scroll_up(n)"]
        Rot["grid.rows[top..=bot].rotate_left(1)<br/>同步 rotate hi & dirty_rows<br/>(零堆分配复用底行 Vec)"]
        Rot --> Keep{"!using_alt_screen<br/>且 max_scrollback > 0?"}
        Keep -- 否 --> NoHist["若主屏: shift_top_lines(1)<br/>fill_row(bottom, blank)"]
        Keep -- 是 --> Trim["按 hi 上界裁剪尾部空白<br/>keep = trimmed_len(&row[..hi])"]
        Trim --> Full{"scrollback.len()<br/>>= max_scrollback?"}
        Full -- 是 --> Evict["shift_top_lines(1):<br/>evicted_lines += 1<br/>blocks.shift_lines(1)<br/>shift_marks(1) / shift_frame_top(1)"]
        Evict --> Pop["old = scrollback.pop_front()<br/>recycle_row(old) -> row_pool[class]"]
        Full -- 否 --> Take
        Pop --> Take["stored = take_row_buf(keep)<br/>extend_from_slice(&row[..keep])<br/>scrollback.push_back(stored)"]
        Take --> Pin{"scroll_offset > 0?"}
        Pin -- "scroll_on_output=true" --> Snap["scroll_offset = 0"]
        Pin -- "scroll_on_output=false" --> Hold["scroll_offset = (offset + 1).min(sb.len())<br/>视口钉住用户正在阅读的历史行"]
        Snap --> ClearBot["清空底行前 hi 列并标脏"]
        Hold --> ClearBot
    end

    subgraph AltScreen["备用屏切换 (DEC 47 / 1047 / 1049)"]
        Enter["enter_alt_screen()"] --> E1["保存 alt_cursor & main_scroll_region<br/>std::mem::swap(&mut grid, &mut alt_grid)"]
        E1 --> E2["清空新 grid; scroll_offset = 0<br/>using_alt_screen = true<br/>invalidate_selection() (epoch += 1)"]
        Exit["exit_alt_screen()"] --> X1["swap 回主 grid; 恢复 cursor & scroll_region<br/>using_alt_screen = false<br/>invalidate_selection() (epoch += 1)"]
    end

    subgraph SelSync["选区坐标自动同步 Selection::sync_terminal"]
        Sync["比较 synced_epoch / synced_evicted"]
        Sync -- "epoch 变化<br/>(宽变 Reflow / Alt切换 / 清屏 / RIS)" --> ClearSel["Selection::clear()"]
        Sync -- "evicted 增长<br/>(回滚头部淘汰 Δ 行)" --> ShiftSel["Selection::shift_lines(Δ)<br/>若整段滚出顶部则清空"]
    end

    Evict -. "evicted_lines" .-> Sync
    E2 -. "selection_epoch" .-> Sync
    X1 -. "selection_epoch" .-> Sync
```

这一块有四个极易忽略的工程巧思：

1. **12 档粗粒度行缓冲池（[`ROW_CLASSES`](../../src/terminal/mod.rs#L231)）**：回滚行被裁剪后长度参差不齐，如果按精确长度分配，淘汰出来的旧 `Vec` 很难复用；Rift 将容量归档到 12 个粗粒度档位 `[0, 16, 32, 64, 96, 128, 192, 256, 384, 512, 1024, 2048]`，每档保留最多 `ROW_POOL_PER_CLASS = 128` 个空 `Vec`（[`take_row_buf`](../../src/terminal/mod.rs#L1258) / [`recycle_row`](../../src/terminal/mod.rs#L1272)）。内部浪费控制在 ≤ 33% 以内，却让满 `max_scrollback = 10_000` 之后的稳态日志刷屏几乎零 `malloc`/`free`。
2. **`scroll_offset` 默认钉住历史视口**：当用户上滚翻看历史时（`scroll_offset > 0`），新输出到来会让 `scroll_offset` 同步加 1（上限为 `scrollback.len()`），保证用户正在阅读的那几行不会在眼皮底下跳走；只有开启 `scroll_on_output` 才会在新输出时跳回底部。
3. **绝对坐标系与双代号同步**：整个主屏的历史 + 活屏统一编号为 `0 .. scrollback.len() + grid.len()`（[`abs_line`](../../src/terminal/mod.rs#L1461)）。任何导致前端淘汰的操作统一经 [`shift_top_lines`](../../src/terminal/mod.rs#L503) 同步递增 `evicted_lines` 并前移 `blocks`、`marks`、`frame_top`；而任何破坏绝对行号连续性的结构变更（列宽变化的 Reflow、切换备用屏、`clear_scrollback`、`clear_buffer`、RIS `reset`）则调用 [`invalidate_selection`](../../src/terminal/mod.rs#L497) 递增 `selection_epoch`。这样外部的 `Selection` 无需向 `Terminal` 注册回调，只需在渲染或复制前调用 [`Selection::sync_terminal`](../../src/window/selection.rs#L277) 即可精确平移或清空选区。
4. **主屏与备用屏的完全状态隔离**：除了 `grid` / `alt_grid` 互换，DECSC/DECRC 拥有独立的 `saved` / `saved_alt` 槽位（[`active_saved_cursor_mut`](../../src/terminal/mod.rs#L874)），Kitty 键盘协议也维护独立的 `kitty_main` / `kitty_alt` 栈（[`kitty_stack`](../../src/terminal/extras.rs#L131)）。对于 `DECSET 1049`，先保存主屏光标再切入备用屏；`DECRST 1049` 先退出备用屏再恢复主屏光标（[ansi.rs](../../src/terminal/ansi.rs#L370-L380)），确保 `vim` / `less` 退出后主屏光标、滚动区和键盘模式丝毫不乱。

---

## 6. 缩放与文本重排算法：`src/terminal/reflow.rs`

终端缩放（[`Terminal::resize`](../../src/terminal/reflow.rs#L110-L160)）是终端模拟器中最容易出 bug 的环节之一：既要处理宽字符跨行、软换行合并、光标追踪、语义块行号重映射，还要兼容现代 shell 提示符（p10k / starship）与内联 TUI（Claude Code / ink）在 `SIGWINCH` 时的重绘约定。

```mermaid
flowchart TD
    Start(["Terminal::resize(cols, rows)"]) --> Clamp["钳制至 1..=MAX_COLS(2000) × 1..=MAX_ROWS(1000)<br/>尺寸未变则早退"]
    Clamp --> WChg{"cols != old_cols?"}
    WChg -- 是 --> ClearPrompt["clear_prompt_for_resize()<br/>若主屏正处于 OSC 133 提示符(A后C前)<br/>擦除提示符到屏底并归位 cursor=(pl,0)"]
    WChg -- 否 --> AltChk
    ClearPrompt --> AltChk{"using_alt_screen?"}

    AltChk -- 是 --> AltBranch["1. reflow_main 仍对后台主屏 alt_grid 执行重排<br/>2. 当前备用屏 grid 仅 simple_resize 裁剪/补白<br/>(全屏 TUI 收到 SIGWINCH 后自行重绘)"]
    AltChk -- 否 --> MainBranch["1. reflow_main 对主屏 grid + scrollback 重排<br/>2. 后台 alt_grid 仅 simple_resize"]

    subgraph ReflowMain["reflow_main 核心逻辑"]
        KeepEnd["计算 keep_end = max(cursor.row, 最后非空行)<br/>丢弃光标下方纯空尾行"] --> SameCol{"new_cols == old_cols?<br/>(仅高度变化)"}

        SameCol -- 是 --> RowOnly["变矮: 顶行(至多 cur_row 行)推入 scrollback<br/>变高: 从 scrollback 尾部拉回行补齐<br/>保持光标留在可视屏内"]

        SameCol -- 否 --> Concat["合并 all = scrollback ++ main[..=keep_end]<br/>定位 cursor_abs"]
        Concat --> FrameTop["计算内联 TUI 保护起点 tail = frame_top<br/>(并回退至其所属逻辑行首)"]
        FrameTop --> LoopRows{"遍历物理行 i < all.len()"}

        LoopRows -- "i >= tail<br/>(DEC 2026 内联 TUI 活帧)" --> CropTui["simple_resize_row 仅裁剪/补白不重排<br/>确保 TUI '光标上移 N 行擦除' 数学不失效"]
        LoopRows -- "单行无 wrap 且无光标<br/>且内容 <= new_cols 且无 spacer" --> FastRow["零分配快路径: 直接复用原 Vec 并 truncate"]
        LoopRows -- "普通逻辑行 [start..=end]" --> Gather["合并软换行 (row.last().wrap())<br/>提取 (Cell, width=1|2) 至复用 scratch units<br/>记录 cursor_unit"]
        Gather --> WrapU["wrap_units(units, new_cols)<br/>宽字符放不下时放 F_SPACER 并置 F_WRAP<br/>追踪新光标 (rr, cc)"]

        CropTui --> RemapRec["记录旧行 -> 新行映射 remap[old] = new"]
        FastRow --> RemapRec
        WrapU --> RemapRec
        RemapRec --> LoopRows

        LoopRows -- 完成 --> SplitOut["grid_start = (total - new_rows).min(cr)<br/>切分新 scrollback 与新 grid<br/>超 max_scrollback 部分淘汰并 recycle_row"]
        SplitOut --> RemapAll["通过 map_line 重映射:<br/>blocks.remap_lines / marks / frame_top"]
    end

    MainBranch --> ReflowMain
    AltBranch --> ReflowMain
    ReflowMain --> Post["列宽变则 wrap_next=false & invalidate_selection()<br/>重置滚动区、重建 8 列 tab_stops、标全脏"]
```

三个极具实战价值的设计考量：

1. **为什么在备用屏缩放时也要重排后台主屏？** 当用户在 `vim` 里拖大/拖小窗口再退出 `vim` 时，主屏内容应立即匹配新宽度，而不是残留旧宽度错位。因此 [`resize`](../../src/terminal/reflow.rs#L121-L137) 在 `using_alt_screen == true` 时把隐藏在 `alt_grid` 里的主屏抽出来走 `reflow_main`，而把当前可见的备用屏交给 `simple_resize`（全屏应用收到 `SIGWINCH` 后会自己全量重绘）。
2. **`clear_prompt_for_resize` 避免提示符级联复制**：与 kitty / Ghostty 相同，当 shell 停在提示符（OSC 133 `A` 之后、`C` 之前）且窗口宽度改变时，shell 收到 `SIGWINCH` 会重画提示符。如果终端先重排旧提示符占了 2 行，shell 又往下画一遍，就会留下满屏残影。[`clear_prompt_for_resize`](../../src/terminal/reflow.rs#L167-L198) 在宽度变化前直接擦除从 `prompt_start_line()` 到屏底的内容并把光标停在 `(prompt_row, 0)`。
3. **`frame_top` 保护内联 TUI（Claude Code / ink）不被重排破坏**：现代 CLI Agent（基于 ink 等框架）不切备用屏，而是在主屏底部用 DEC 2026 同步输出配合“上移 N 行 + 擦除至屏底”原地重绘交互面板。若窗口缩窄把面板 5 行重排成了 9 行，Agent 下一帧只上移 5 行擦除，顶部 4 行就会永久泄露到回滚区。[`set_sync_output`](../../src/terminal/extras.rs#L43-L61) 记录每次同步更新触及的最高绝对行号作为 `frame_top`，[`reflow_main`](../../src/terminal/reflow.rs#L278-L307) 对 `i >= tail` 的活帧行只做 `simple_resize_row` 裁剪不增减行数，彻底解决内联 TUI 缩放花屏。

---

## 7. 语义提示（OSC 133 / 633 / 7 / 1337）与命令块状态机

语义集成让 Rift 知道“哪几行是提示符、用户到底敲了什么命令、命令何时开始输出、退出码是多少、当前工作目录在哪”，直接支撑 Warp 风格命令块 UI、失败命令自动修复、危险命令执行预览（Exec Preview）以及 AI 代理检测。

### 7.1 `BlockManager` / `OscState` 状态机

[`Terminal::handle_osc133`](../../src/terminal/semantic.rs#L239-L277) 与 [`handle_osc633`](../../src/terminal/semantic.rs#L282-L295) 驱动 [`BlockManager`](../../src/tools/blocks.rs#L21) 内部的 `OscState` 状态转移：

```mermaid
stateDiagram-v2
    [*] --> Idle : 初始 (osc.seen = false)

    Idle --> PromptDrawing : OSC 133;A<br/>prompt_line = line<br/>stale_mouse_off()
    Idle --> Editing : OSC 133;B (缺失 A 兜底)<br/>prompt_line = cmd_start = (line, col)

    PromptDrawing --> Editing : OSC 133;B<br/>cmd_start = (line, col)
    PromptDrawing --> PromptDrawing : OSC 133;A (重复提示符)<br/>重置 prompt_line

    Editing --> Editing : 同行 OSC 133;B (提示符重绘/双集成去重)<br/>覆盖最后一段起点
    Editing --> Editing : 下移新行 OSC 133;B (PS2 续行提示符)<br/>追加至 cont_starts
    Editing --> Editing : OSC 633;E;cmd<br/>缓存 authoritative explicit 文本
    Editing --> Running : OSC 133;C<br/>消费 cmd_start 与 explicit<br/>创建 running CommandBlock 并计时
    Editing --> PromptDrawing : OSC 133;A (空回车/Ctrl+C取消)<br/>清空 cmd_start 与 cont_starts

    Running --> Running : OSC 633;E;cmd (Bash precmd 延迟补发)<br/>回填 running.command
    Running --> Running : 主屏 ED 2 (clear 命令)<br/>若 cmd_line >= screen_top 置 running_erased=true
    Running --> Finished : OSC 133;D (可选 exit)<br/>若 col=0 取上一行 否则取当前行<br/>记录 duration_ms 与 FinishedCommand
    Running --> Running : 缺 D 直接来新 B+C<br/>自动以 exit=None 结算旧块并开新块

    Finished --> PromptDrawing : 下一个 OSC 133;A<br/>若未擦除则入队 blocks (上限 2000)
```

几个关键的边界处理值得重点关注：

- **双 Shell 集成共存去重**：许多用户的 `~/.zshrc` 里原本就装了 iTerm2 或 VS Code 的 shell integration，会发出 `B, B, C;, C, D, D` 甚至空回车 `C;/D`。[`on_command_start`](../../src/tools/blocks.rs#L210) 对同行重复 `B` 执行覆盖；[`on_command_output`](../../src/tools/blocks.rs#L280) 只有当 `cmd_start.take()` 为 `Some` 时才建块，天然吞掉紧随其后的重复 `C` 或无 `B` 的孤立 `C`（见测试 [`duplicate_marks_from_two_integrations_make_one_block`](../../src/terminal/semantic.rs#L628)）。
- **OSC 633;E 权威文本优先于屏幕抓取**：Zsh/Bash/Fish 钩子通过 `OSC 633;E;<escaped>` 发送用户实际提交的原始命令（`\` → `\\`，`;` 与控制符 → `\xNN`，上限 8192 字节，[`unescape_command`](../../src/terminal/semantic.rs#L322) 还原），彻底摆脱 p10k 右提示符残影（`─╯`）、瞬态提示符（transient prompt）与自动补全灰字的干扰；无 633;E 时才回退到 [`marked_input`](../../src/terminal/semantic.rs#L82)（按 `B` 标记拼接各输入段并用 [`strip_rprompt`](../../src/terminal/semantic.rs#L351) 剥离盒绘残影）。
- **Exec Preview 的命令提取与幽灵文本过滤**：按下回车前，[`Terminal::pending_command_line`](../../src/terminal/semantic.rs#L153-L169) 决定是否拦截危险命令。若存在 OSC 133 且 [`at_shell_prompt()`](../../src/terminal/semantic.rs#L100) 为真，则拼接 `typed_input()`（光标前）+ `cursor_tail()`（光标后非幽灵文本，[`is_ghost`](../../src/terminal/semantic.rs#L357) 识别 `dim` 或灰度索引 8 / 240..=248 / 暗灰 RGB 以排除 zsh-autosuggestions）；若无 shell 集成，则调用启发式 [`scrape_command_line`](../../src/terminal/semantic.rs#L173) 沿软换行和 PS2（`> `、`for> `）向上回溯至 12 种常见 PS1 终止符。备用屏或命令执行中永远返回 `None`。
- **OSC 7 / 1337 路径安全过滤**：[`parse_file_uri`](../../src/terminal/semantic.rs#L394) 百分号解码 `file://host/path` 后经 [`is_safe_cwd`](../../src/terminal/semantic.rs#L389) 校验，[`handle_osc1337`](../../src/terminal/semantic.rs#L305) 同样拒绝任何含 ASCII 控制字符（`0x00..=0x1f`, `0x7f`）的恶意路径，防止远端输出通过 CWD 向下游（如新建标签页或 git 探测）注入控制字节。
- **防泄漏鼠标追踪清理**：[`stale_mouse_off`](../../src/terminal/extras.rs#L119) 在收到 `OSC 133;A`（shell 重新接管 tty）以及子进程退出（[pane.rs](../../src/window/pane.rs#L433)）时自动关闭残留的 `1000/1002/1003` 与 `1006` 鼠标模式，避免崩溃或被 `SIGKILL` 的 TUI 把后续鼠标点击变成满屏 `0;15;19M` 垃圾字符。

---

## 8. 零入侵 Shell 集成注入：`src/shell_integration/`

Rift 通过 `include_str!` 把 Zsh / Bash / Fish 四份集成脚本直接编进二进制，启动 shell 时绝不修改用户的 `.zshrc` / `.bashrc` / `config.fish`。

```mermaid
flowchart TD
    Spawn(["Pty::try_spawn_shell_with_waker"]) --> Env["读取 $SHELL 与 RIFT_NO_SHELL_INTEGRATION"]
    Env --> Det{"Shell::detect($SHELL)<br/>且未禁用?"}

    Det -- "未命中或已禁用" --> Raw["按 $SHELL 直接启动<br/>(已知 shell 加 -l; 未知直接执行;<br/>空则 new_default_prog)"]
    Det -- "Zsh / Bash / Fish" --> Install["installed_dir()<br/>原子 write_if_changed (.tmpPID + rename)<br/>至 $XDG_CONFIG_HOME/rift/shell<br/>成功路径缓存于 Mutex，失败不缓存"]

    Install -- "落盘失败" --> Raw
    Install -- "成功" --> Branch{"按 Shell 分发"}

    Branch -- "Zsh" --> Z1["zsh -l<br/>设 ZDOTDIR=rift/shell/zsh<br/>保存 RIFT_ORIG_ZDOTDIR"]
    Z1 --> Z2[".zshenv 立即还原用户 ZDOTDIR<br/>source 用户真实 .zshenv"]
    Z2 --> Z3["交互式时加载 rift-integration.zsh<br/>挂一次性 precmd: _rift_bootstrap"]
    Z3 --> Z4["待用户 .zshrc (p10k/omz/starship) 加载完<br/>首帧前注册: _rift_precmd 置顶 + preexec(633;E+133;C)<br/>+ chpwd(OSC 7) + zle-line-init(133;B)"]

    Branch -- "Bash" --> B1["bash --rcfile rift.bash -i"]
    B1 --> B2["模拟登录 shell 依次 source<br/>/etc/profile -> .bash_profile/.bash_login/.profile/.bashrc"]
    B2 --> B3["包裹 PROMPT_COMMAND (兼容数组与字符串):<br/>首 _rift_precmd_first (history取633;E + D + A + OSC7)<br/>尾 _rift_precmd_last (PS1/PS2 追加 133;B)"]
    B3 --> B4{"Bash >= 4.4?"}
    B4 -- 是 --> B5["PS0 追加 133;C"]
    B4 -- 否 --> B6["set -o functrace + trap _rift_debug DEBUG<br/>(无冲突时发 133;C)"]

    Branch -- "Fish" --> F1["fish --login --init-command 'source rift.fish'"]
    F1 --> F2["注册 fish_preexec 发 633;E"]
    F2 --> F3{"Fish major >= 4?"}
    F3 -- 是 --> F4["早退: 复用 Fish 4 原生 OSC 133/7"]
    F3 -- 否 --> F5["注册 PWD(OSC 7, %2f->/) / preexec(C) / postexec(D)<br/>首次 fish_prompt 时懒包装原 fish_prompt 追加 B"]
```

各 shell 的细节权衡非常考究：

- **Zsh 永不改写 `PS1`/`PROMPT`**（[rift-integration.zsh](../../src/shell_integration/zsh/rift-integration.zsh#L6-L8)）：Powerlevel10k / Starship 等异步提示符框架会动态重建 `PROMPT`，直接拼转义序列极易被冲掉或打乱宽度计算；Rift 改为利用 `zle-line-init` 钩子在提示符完全绘完后输出 `133;B`，并通过一次性 `_rift_bootstrap` 等 `.zshrc` 加载完毕后把 `_rift_precmd` 插到 `precmd_functions` 队首，保证 `$?` 不被其他插件污染。
- **Bash 3.2（macOS 系统自带）兼容**：[rift.bash](../../src/shell_integration/bash/rift.bash#L29) 处理了 macOS Bash 3.2 `printf '%02X'` 对 `>= 0x80` 字节符号扩展的怪癖（截取末两位 `${h: -2}`）；避开了在函数内永远返回 `1` 的 `HISTCMD`，改用 `builtin history 1` 正则解析历史序号判断是否有新命令执行；对 `< 4.4` 没有 `PS0` 的版本使用 `functrace` + `DEBUG` trap 使 `(exit 42)` 等子 shell 也能正常发射 `133;C`。
- **Fish URL 编码斜杠修复**：`string escape --style=url` 会把路径分隔符 `/` 编成 `%2F`，[rift.fish](../../src/shell_integration/fish/rift.fish#L31) 显式用 `string replace -a -i '%2f' '/'` 还原，确保 `parse_file_uri` 能正确切分 `file://host/path`。

---

## 9. 内联图像（`images.rs`）与 Stage A 终端加固特性（`extras.rs`）

### 9.1 Kitty 图形协议（`src/terminal/images.rs`）

[`ImageStore`](../../src/terminal/images.rs#L82-L100) 实现了 Kitty 图形协议的直接 base64 传输子集（覆盖 `kitty +kitten icat`、`chafa --format=kitty`、`viu`、`timg`、`wezterm imgcat`），核心特点：

- **分片重组与动作分发**：[`handle_kitty_command`](../../src/terminal/images.rs#L302) 支持 `a=t`（仅传输）、`a=T`（传输并放置）、`a=p`（放置已有 ID）、`a=d`（按 ID 或清空删除）；`m=1` 时将首片控制键与分片载荷累积在 `PendingTransmission`，直至 `m=0` 才 base64 解码。若累积超过 `MAX_PENDING_B64`（约 85 MiB），置 `discarding = true` 静默吞掉剩余分片防止内存膨胀。
- **零外部图片库依赖的内置 PNG 解码器**：[`decode_png`](../../src/terminal/images.rs#L525) 支持 `f=100`（8-bit 非交错灰度/RGB/调色板+tRNS/灰+Alpha/RGBA，含全部 5 种 PNG 扫描线滤波器 None/Sub/Up/Average/Paeth）以及 `f=24`/`f=32` 原始像素。在分配任何像素缓冲前先校验 [`dims_ok`](../../src/terminal/images.rs#L40)（单边 ≤ `MAX_DIM = 8192`，单图 ≤ `MAX_IMAGE_BYTES = 64 MiB`）；解压 IDAT 时用 [`inflate_zlib`](../../src/terminal/images.rs#L637) 的 `.take(limit + 1)` 严格拦截压缩炸弹（zip-bomb）。
- **256 MiB LRU 淘汰与 O(1) 行位图快拒**：总解码字节上限 `STORE_BUDGET = 256 MiB`，超限时按内部可变 `tick` / `used` 时钟淘汰最久未用图片（[`evict_to_budget`](../../src/terminal/images.rs#L190)）。为了避免渲染普通纯文本终端时每格查哈希表，[`ImageStore`](../../src/terminal/images.rs#L95) 维护 `placed_ids` 和按 64 行分字的 `row_mask: Vec<u64>`，无图片行在 [`row_has_image`](../../src/terminal/images.rs#L149) 中一条位测试 O(1) 返回 `false`。注意简化权衡：placement 使用绝对 grid 坐标，不随文本滚入 scrollback。

### 9.2 Stage A 加固特性速览（`src/terminal/extras.rs`）

| 特性 | 控制序列 | 关键常量 / 不变量 | 源码 |
|---|---|---|---|
| 同步输出 (Synchronized Output) | `DECSET/DECRST 2026` | `SYNC_TIMEOUT = 150 ms` 安全超时防应用漏发结束符；结束后把 `sync_min_line` 写入 `frame_top` | [`set_sync_output`](../../src/terminal/extras.rs#L43) |
| 鼠标追踪优先级 | `DEC 1000 / 1002 / 1003` + `1006` | 三个模式位独立记录，生效优先级 `AnyEvent(1003) > ButtonTrack(1002) > Press(1000) > None` | [`set_mouse_flag`](../../src/terminal/extras.rs#L95) |
| Kitty 键盘标志栈 | `CSI > / < / = / ? u` | 主/备用屏各独立栈，`KITTY_STACK_MAX = 16`，仅保留低 5 位（`flags & 0x1f`） | [`kitty_push`](../../src/terminal/extras.rs#L150) |
| 标题栈 | `CSI 22 / 23 t` | `MAX_TITLE_STACK = 10`，支持窗口标题与图标标题 | [`push_title`](../../src/terminal/extras.rs#L189) |
| OSC 8 超链接 | `OSC 8 ; params ; URI` | `MAX_URI = 8192`，近 64 条去重；表满 65,535 时全屏清 link 槽并重置表防溢出 | [`set_hyperlink`](../../src/terminal/extras.rs#L210) |
| 桌面通知 | `OSC 9` / `OSC 777;notify` | `MAX_NOTIFICATIONS = 32`；OSC 9 显式过滤 ConEmu `9;4`/`9;9` 进度/目录扩展 | [`handle_osc_extra`](../../src/terminal/extras.rs#L404) |
| 配色查询与调色板覆写 | `OSC 4 / 10 / 11 / 12 / 104` | 返回 16-bit `rgb:rrrr/gggg/bbbb` 格式，沿用请求终止符（BEL 或 ST）；`palette_gen` 通知渲染器 | [`handle_osc_extra`](../../src/terminal/extras.rs#L345) |
| 查询响应队列 | DSR / DA / DECRQM / XTVERSION | [`queue_response`](../../src/terminal/extras.rs#L464) 硬顶 1024 条防查询洪泛撑爆内存 | [`queue_response`](../../src/terminal/extras.rs#L464) |

---

## 10. 键盘与鼠标协议编码器：`src/input.rs`

[`input.rs`](../../src/input.rs#L1) 将平台相关的 `winit::event::KeyEvent` 剥离为纯数据结构 [`KeyInput`](../../src/input.rs#L125)（含逻辑键 `key`、去修饰符基字符 `base`、US 物理键位 `base_layout`、文本 `text`、键区 `location`、事件类型 `state`、修饰符 `mods` 和左右 Alt 侧 `alt_side`），使所有黄金字节序列单测都可脱离事件循环独立运行。

```mermaid
flowchart TD
    In(["KeyInput + EncodeOpts"]) --> Mode{"kitty_flags & (1 | 8) != 0?"}

    Mode -- "否 (Legacy Xterm)<br/>(仅设 flag 2/4/16 不启用 Kitty)" --> LRel{"state == Release?"}
    LRel -- 是 --> Drop1(["返回 None"])
    LRel -- 否 --> LNamed{"Key::Named(n)?"}

    LNamed -- 是 --> LPad{"app_keypad && !sup<br/>且在 Numpad?"}
    LPad -- 是 --> LSS3["SS3 小键盘序列<br/>ESC O M/p..y/k/m/j/o/n/l/X"]
    LPad -- 否 --> LSpec{"Enter / Tab / BS / Esc /<br/>macOS Cmd+BS/Arrows / Func"}
    LSpec -- "Shift+Enter" --> SE["依 ShiftEnter 配置:<br/>EscCr(\\e\\r) / CsiU(\\e[13;2u) / Lf(\\n)"]
    LSpec -- "方向键/Home/End/F1-F20" --> LFunc["无修饰: DECCKM/SS3 决定 ESC O 或 ESC [<br/>有修饰: CSI 1;m X 或 CSI n;m ~"]

    LNamed -- 否 --> LSup{"mods.sup?"}
    LSup -- 是 --> Drop2(["返回 None<br/>(Cmd 组合不发给传统程序)"])
    LSup -- 否 --> LMeta["判定 meta = alt_is_meta()<br/>(macOS 按 OptionAsMeta 与左右 Alt 区分)"]
    LMeta --> LCtrl{"mods.ctrl?"}
    LCtrl -- 是 --> CtrlB["base(ASCII) 回退 US base_layout<br/>-> ctrl_byte() (0x00..0x1f/0x7f)<br/>若 meta 则加 ESC 前缀"]
    LCtrl -- 否 --> LMeta2{"meta == true?"}
    LMeta2 -- 是 --> MetaOut["ESC + meta_text()<br/>(防 macOS 组合字 å 泄露)"]
    LMeta2 -- 否 --> PlainOut["text_of() UTF-8 字节"]

    Mode -- "是 (Kitty Keyboard Protocol)" --> KRel{"state == Release<br/>&& flag 2 == 0?"}
    KRel -- 是 --> Drop3(["返回 None"])
    KRel -- 否 --> KNamed{"非 Space 命名键?"}

    KNamed -- 是 --> KBasic{"Enter(13)/Tab(9)/BS(127)?"}
    KBasic -- "flag 8 关 && 无修饰" --> KRaw["保持 \\r / \\t / 0x7f<br/>且忽略 Release (保证 reset 可用)"]
    KBasic -- "其他" --> KCsiU1["csi_u(code/PUA, None, bits, ev, None)"]
    KNamed -- "Escape(27)" --> KCsiU2["csi_u(27, None, bits, ev, None)"]
    KNamed -- "裸修饰键 Shift/Ctrl/Alt/Super" --> KMod{"flag 8 开?"}
    KMod -- 是 --> KCsiU3["csi_u(PUA 57441..57450, ...)"]
    KMod -- 否 --> Drop4(["返回 None"])
    KNamed -- "方向/功能键" --> KFunc["func_spec(kitty=true)<br/>注意 F3 走 CSI 13 ~ 而非 SS3 R"]

    KNamed -- "否 (文本键含 Space)" --> KAll{"flag 8 关且仅无修饰/Shift?"}
    KAll -- 是 --> KPlain["非 Release 时发纯文本 text_of()"]
    KAll -- 否 --> KFull["拼装完整 CSI u:<br/>code[:shifted[:base_layout]] (flag 4)<br/>; mods[:ev] (flag 2)<br/>; codepoints (flag 8+16 无 Ctrl/Alt/Sup) u"]
```

编码器中几个容易踩坑但被源码精细处理过的点：

- **非拉丁键盘下的 `Ctrl+C` 救生索**：在俄文/希腊文键盘布局下，`base_char()` 是非 ASCII（如西里尔字母 `'с'`）。Legacy 路径 [`encode_legacy`](../../src/input.rs#L795-L798) 会先过滤 ASCII 再回退到物理 US 键位 `base_layout`（`'c'`），保证任何布局下 `Ctrl+C` 都能发 `0x03`；而 Kitty 路径在启用 flag 4（alternate keys）时会把两者同时编码成 `CSI 1089::99;5u`。
- **macOS `OptionAsMeta` 左右分治**：通过 [`note_modifiers`](../../src/input.rs#L203) 追踪 `lalt_state` / `ralt_state` 存入原子变量 `ALT_SIDES`，默认 `OptionAsMeta::Left` 让左 Option 当 Meta（发 `ESC a`）而右 Option 保留 macOS 字符组合（如 `Option+a` → `å`），两套编码器共用同一套 [`alt_is_meta`](../../src/input.rs#L536) 判定。
- **防泄漏 Release 事件**：线程局部表 [`FORWARDED`](../../src/input.rs#L281) 记录哪些物理键的 Press 真正发给了 PTY，只有被转发过 Press 的键才转发 Release（防止触发 Rift 快捷键的按键把孤立 Release 漏进 TUI）；窗口失焦时 [`reset_focus_state`](../../src/input.rs#L301) 一并清零 `ALT_SIDES` 和 `FORWARDED`。
- **鼠标编码与防幽灵释放**：[`MouseTracker`](../../src/input.rs#L414-L475) 记住当前按住的按键与 `last_cell`，对同单元格移动去重，拦截没有前置 Press 的幽灵 Release，同时正确处理“按下时不按 Shift、释放时按着 Shift”的场景；支持 SGR 1006（`CSI < cb ; col ; row M/m`，无坐标上限）与传统 X10（`CSI M <cb+32> <col+33> <row+33>`，坐标饱和钳制在 255）。

---

## 11. 窗口管理、分屏树与选区：`src/window/`

### 11.1 对象关系与泛型分屏树

```mermaid
classDiagram
    class WindowManager {
        -win: u64
        +tabs: Vec~Tab~
        +active_tab: usize
        -next_pane_id: usize
        -last_area: PaneRect
        -last_cell: Pair_usize
        -rr_next: usize
        -backlog: bool
        +pane_inset: usize
        +process_all_output_with_sink(sink) bool
        +resize_to(cw, ch, area)
        +flush_pending_resize()
        +split_active(dir, area, min) bool
        +locate_pane(uid) Option
    }

    class Tab {
        +title: String
        +custom_title: bool
        +root: PaneTree
        +active: usize
        +zoomed: bool
        +pending_area: Option~PaneRect~
        -last_layout: Option
        +resize_to(cw, ch, area, inset)
        +layouts(area) Vec
        +split(dir, pane)
        +close_pane(area) bool
        +focus_pane(idx)
    }

    class PaneNode~T~ {
        <<enum>>
        Leaf(T)
        Split(dir, ratio, first, second)
        Empty
        +layouts(area)
        +borders(area)
        +min_extent_with_inset(...) usize
        +row_weight(dir) usize
        +nudge_ancestor_with_inset(...) bool
        +close_with_focus(area, removed) usize
    }

    class Pane {
        +id: usize
        +terminal: Terminal
        +pty: PtyKind
        +vt_parser: vte_Parser
        +backlog: bool
        -carry: Vec~u8~
        -carry_pos: usize
        +exited: Option~u32~
        +act: PaneActivity
        -last_pixel_size: Pair_u16
        +process_output_budget_with_sink(budget, sink) bool
        +resize_with_pixels(cols, rows, px_w, px_h)
        +flush_responses()
    }

    class PtyKind {
        <<enum>>
        Local(Pty)
        Ssh(SshPty)
        Inert
        +try_read() Option~Vec_u8~
        +write(data)
        +resize_with_pixels(...)
    }

    class Selection {
        +start: Pos
        +end: Pos
        +active: bool
        +dragging: bool
        +mode: SelMode
        -synced_evicted: Option~u64~
        -synced_epoch: Option~u64~
        +sync_terminal(term) bool
        +row_span(row, cells, cols) Option
        +extract_text(line_fn) String
    }

    WindowManager "1" *-- "1..*" Tab : tabs
    Tab "1" *-- "1" PaneNode~T~ : root (T = Pane)
    PaneNode~T~ "1" o-- "0..2" PaneNode~T~ : first / second
    PaneNode~T~ "1" *-- "0..1" Pane : Leaf(Pane)
    Pane "1" *-- "1" PtyKind
    Pane "1" *-- "1" Terminal
    Selection ..> Terminal : 绝对行号 + epoch/evicted 同步
```

[`PaneNode<T>`](../../src/window/tab.rs#L205-L215) 设计为泛型二叉树，有两个直接收益：一是几何算法单元测试可以用 `PaneNode<u32>` 脱离真实 PTY 运行；二是会话恢复 [`WindowManager::restore_layout`](../../src/window/manager.rs#L438) 可以直接传 `PaneNode<Option<String>>`（叶子存 CWD）并通过 [`map_leaves`](../../src/window/tab.rs#L724) 一次性映射成真实 `PaneTree`。

分屏树中的关键几何算法与不变量：

- **两种遍历序**：叶子索引采用**中序遍历**（左到右、上到下）；分隔线（[`SplitBorder`](../../src/window/tab.rs#L740)）索引采用**前序遍历**。点击分隔线 [`border_hit`](../../src/window/tab.rs#L765) 在容差内按**最近距离优先**（而非前序优先）命中，解决 T 形交叉点误拖父分隔线的问题。
- **边距与分隔线缩进分离**：外框留白由 [`Padding::apply`](../../src/window/tab.rs#L105) 计算（可选 `balance` 将不足一格的余数像素平分到两侧居中）；内部每条分隔线宽 `BORDER = 1 px`，文字区通过 [`inset_at_dividers`](../../src/window/tab.rs#L135) 仅在贴近内部分隔线的边向内缩 `pane_inset`（= `padding.x / 2`），而分隔线绘制与鼠标拖动命中依然使用原始 `Tab::layouts` 几何，保证缩进条内的像素仍归属相邻 Pane。
- **最小尺寸递归钳制（[`clamp_ratio`](../../src/window/tab.rs#L254)）**：每个叶子至少保留 `MIN_COLS = 20` × `MIN_ROWS = 5` 格（加上分隔线两侧的 `pane_inset`），[`min_extent_with_inset`](../../src/window/tab.rs#L500) 同向相加（含 `BORDER`）、异向取 `max`。当浮点数 `t * lo` 截断会小 1 px 时，循环按 ULP 递增 `f32::from_bits(lo.to_bits() + 1)` 保证精确满足下界；当窗口极小无法同时满足左右子树下限时，按比例 `m1 / (m1 + m2)` 回退，而非粗暴归 0.5 压碎多窗格子树。
- **同向链加权均分与自动防压扁**：[`row_weight`](../../src/window/tab.rs#L530) 统计同向链中并联的格子数，使得 `((0|1)|2)` 均分时根比例为 `2/3` 而非 `1/2`；当单行/单列连续分屏超过 `MAX_HALVED_ROW = 6` 时，[`Tab::split`](../../src/window/tab.rs#L1004-L1007) 自动触发 `equalize()` 避免反复折半把最新 Pane 压成零宽。
- **关闭焦点吸收与拒绝操作不破坏 Zoom**：关闭 Pane 时 [`close_with_focus`](../../src/window/tab.rs#L698) 找到它的兄弟子树叶子集合（`sibling_range`），由 [`absorb_target`](../../src/window/tab.rs#L345) 选出**共享边最长**的邻居承接焦点；而 [`split_active`](../../src/window/manager.rs#L337) / [`split_pane_in`](../../src/window/manager.rs#L412) / [`resize_dir_with_inset`](../../src/window/tab.rs#L1094) 都会先校验前置条件再决定是否 `unzoom`，拒绝的分屏或缩放绝不破坏当前缩放态或焦点。
- **稳定跨窗口 `pane_id`**：[`WindowManager::for_window`](../../src/window/manager.rs#L81) 用 `pane_id(win, seq)` 将窗口 ID 编码进高比特，让全局的 Agents / Review / MCP 子系统可以用唯一 `pane_uid` 定位任意窗口的任意 Pane，不受标签页重排或分屏关闭导致的索引变动影响。

### 11.2 缩放与惰性非活动标签页重排时序

窗口拖拽调整大小时，若用户开了 10 个各带 10,000 行回滚的标签页，同步全部重排会让拖窗掉帧。Rift 采用**活动标签页即时重排 + 非活动标签页记录 `pending_area` 延迟重排**的策略：

```mermaid
sequenceDiagram
    participant App as App (窗口事件)
    participant WM as WindowManager
    participant ActTab as 活动 Tab
    participant IdleTab as 非活动 Tab × N
    participant Pane as Pane
    participant Term as Terminal
    participant PTY as PtyKind (TIOCSWINSZ)

    App->>WM: resize_to(cw, ch, area)
    WM->>WM: 记录 last_area, last_cell
    WM->>ActTab: resize_to(cw, ch, area, pane_inset)
    ActTab->>ActTab: tree_layouts(area) + inset_at_dividers()
    Note over ActTab: 若 zoomed 则活动 Pane 覆盖为完整 area
    loop 每个 Pane
        ActTab->>Pane: resize_with_pixels(cols, rows, px_w, px_h)
        alt cols/rows 变化
            Pane->>Term: Terminal::resize(cols, rows) [触发 Reflow]
        end
        alt cols/rows 或 pixel_size 变化 (含字体缩放/DPI变化)
            Pane->>PTY: ioctl TIOCSWINSZ (cols, rows, px_w, px_h)
        end
    end

    WM->>IdleTab: tab.pending_area = Some(area)<br/>(零开销，不触发隐藏 Tab 的 Reflow)

    Note over App,IdleTab: 稍后用户切换标签页
    App->>WM: switch_tab(idx) / next_tab() / close_current()
    WM->>WM: flush_pending_resize()
    WM->>IdleTab: pending_area.take() -> resize_to(last_cell, area, inset)
    IdleTab->>Pane: resize_with_pixels(...) -> Reflow + TIOCSWINSZ
```

同时注意 [`Pane::resize_with_pixels`](../../src/window/pane.rs#L471-L482) 额外缓存了 `last_pixel_size: (u16, u16)`：即使字体缩放或切换 Retina 显示器后 `(cols, rows)` 凑巧没变，只要物理像素宽高变了，依然会重新发送 `TIOCSWINSZ`，让依赖像素尺寸的 Kitty 图形 / Sixel 客户端即时感知。

### 11.3 Round-Robin 输出解析时间预算与 `carry` / `backlog`

当一个分屏在跑 `yes` 狂刷输出，而旁边分屏里用户在交互输入时，单线程事件循环必须做到两件事：**不被单个 Pane 饿死其他 Pane**，以及**不被解析本身卡死渲染和键盘事件**。

```mermaid
sequenceDiagram
    participant EL as winit EventLoop
    participant LC as lifecycle::about_to_wait
    participant WM as WindowManager (rr_next)
    participant P1 as Pane A (刷屏 yes)
    participant P2 as Pane B (交互输入)

    EL->>LC: about_to_wait()
    LC->>WM: process_all_output_with_sink()
    WM->>WM: first = rr_next % total, rr_next += 1<br/>start = Instant::now() (总预算 8ms)

    Note over WM,P1: Pass 0: 先访问 index >= first (本轮从 Pane A 起)
    WM->>P1: process_output_budget(min(left, 6ms))
    loop 直到预算耗尽或队列空
        P1->>P1: 优先消费上次残留 carry[carry_pos..]<br/>否则 pty.try_read()
        P1->>P1: feed_until(8KB 切片检查 deadline)
        alt 块内超时 (from + used < data.len())
            P1->>P1: 保存 carry = data, carry_pos = from+used<br/>backlog = true, break
        else 块消费完
            P1->>P1: pty.return_buf(data) 归还缓冲池
            alt bytes >= 4MB 或 elapsed >= deadline
                P1->>P1: backlog = true, break
            end
        end
    end
    P1-->>WM: changed=true, backlog=true (耗时 ~6ms)

    Note over WM,P2: 剩余 left ≈ 2ms，轮到 Pane B
    WM->>P2: process_output_budget(min(2ms, 6ms))
    P2->>P2: 解析交互回显 (耗时 <0.1ms)<br/>队列空 -> backlog=false
    P2-->>WM: changed=true, backlog=false

    WM-->>LC: changed=true, wm.has_backlog() == true
    LC->>EL: 渲染按 PTY_FRAME_INTERVAL(8ms) 节流<br/>因 has_backlog() 设为 ControlFlow::Poll
    Note over EL,WM: 下一轮 EventLoop 立即回来，且 rr_next 已步进<br/>先服务 Pane B 再服务 Pane A，彻底杜绝饥饿
```

这套调度还嵌套了两个重要副产品：

1. **回显过滤（[`PaneActivity`](../../src/window/pane.rs#L255-L282)）**：Mission Control 需要区分“AI 代理正在吐输出”还是“用户刚刚在键盘上敲字产生的本地回显”。[`Pane::process_output_budget_with_sink`](../../src/window/pane.rs#L417-L425) 规定：在距离最后一次真实用户输入（[`is_user_input`](../../src/window/pane.rs#L268) 排除了聚焦报告与鼠标报告）`ECHO_WINDOW = 150 ms` 以内且本次解析字节 ≤ `ECHO_MAX_BYTES = 8192` 的输出被视为回显，不计入 `act.bytes` / `act.last_output`。
2. **退出横幅严保顺序**：只有当 `!more`（本轮已把该 Pane 的 `carry` 与输出通道彻底排空）且 `pty.exit_status()` 返回 `Some(code)` 时，才注入 `[process exited N] press Enter to close` 并清理过期鼠标模式（[pane.rs](../../src/window/pane.rs#L428-L438)）。

### 11.4 绝对坐标选区：`src/window/selection.rs`

[`Selection`](../../src/window/selection.rs#L25-L45) 支持 4 种模式（[`SelMode`](../../src/window/selection.rs#L14)：`Char` / `Word` / `Line` / `Block`），其设计精髓在于**逻辑选区与视觉选区分离**：

- **逻辑判定 [`contains`](../../src/window/selection.rs#L302)** 用于点击命中测试；**视觉高亮 [`row_span`](../../src/window/selection.rs#L339-L387)** 仿照 Ghostty / Warp / iTerm2：流式选区在非末行止于内容末列 + 1 格（代表选中的换行符），而不是拉满整行空白；在末行若起点未越过内容尾则贴合内容尾，若刻意拖选行尾空白则尊重用户的空白选区；宽字符右半 `'\0'` 自动吸附到左半/右半完整覆盖。
- **跨软换行文本提取与选词**：[`extract_text`](../../src/window/selection.rs#L390) 根据行末 `Cell::wrap()` 拼接软换行（保留行末真实空格，不插 `\n`），仅对硬换行插 `\n` 并裁剪右侧填充空格。双击选词 [`word_at`](../../src/window/selection.rs#L620) 先用 [`logical_line_span`](../../src/window/selection.rs#L601) 展平软换行（半径上限 `MAX_WRAP_RADIUS = 64` 防巨长单行日志卡 UI），剥离行尾 `F_SPACER`，然后优先用 `url_detect::detect_urls` 整段选中 URL，其次识别含 `/` 的路径 token（混合 `Word | Cjk`），最后按字符类（`Word` / `Cjk` / `Emoji` / `Space` / `Other`）扩张。

---

## 12. 关键不变量与易错点

1. **绝不在 UI 主线程对 PTY master fd 执行阻塞 I/O**：所有写操作必须走 `pty-writer` 的 `mpsc::channel` 并受 [`INPUT_HIGH_WATER`](../../src/pty.rs#L62)（4 MiB）约束；任何直接操作 master fd 的阻塞调用都可能复现“主线程卡写 ↔ 输出无人排空”的死锁。
2. **任何新增 `Cell` 或修改 `Cell.x` 的路径都必须同步 `local_extras`**：[`Terminal::cell_extra`](../../src/terminal/mod.rs#L411) 在无全局回收时优先查 `self.local_extras`。如果在 `Terminal` 内部调用了 `cell.set_cluster` / `cell.clear_cluster` / `cell.set_link` 改变了 `extra_id()`，务必调用 [`sync_local_extra_id`](../../src/terminal/mod.rs#L355) 或 [`record_local_extra`](../../src/terminal/mod.rs#L388)，否则渲染器会读不到新镜像（或者退化到加全局读锁）。
3. **修改 `Grid` 热路径时维护 `hi` 与 `dirty_rows`**：绕过 `DerefMut` 直接改 `self.grid.rows[r]` 后，必须调用 `self.grid.raise(r, end)` 或 `mark_row_dirty(r)`；否则 `scroll_up` 会按过时的 `hi` 截断有效字符，增量渲染器也会漏绘该行。
4. **宽字符双格不变量与 `F_SPACER` 区分**：宽字符占据两格：左格 `c != '\0'`，右格 `c == '\0' && !is_spacer()`；行尾因放不下宽字符留下的垫片则是 `c == '\0' && is_spacer()`。所有覆写、擦除（`erase_span`）、插删字符（`insert_chars`/`delete_chars`）、裁剪（`simple_resize_row`）和选区边界（`row_span`/`extract_text`/`word_range`）都必须区分这两者——不能把垫片当成前一格宽字符的右半去清空。
5. **Fastpath 必须与 `vte::Parser` 逐字节行为完全等价**：[`feed_into`](../../src/window/pane.rs#L110) 的 `ground` 标志只在明确返回 Ground 状态后置 `true`（`print` 仅当 `c.is_ascii()`，`csi_dispatch`、`esc_dispatch`）；绝不能在 `execute` 或 `osc_dispatch` 之后盲目置 `ground = true`（因为 C0 控制符可在 CSI/OSC 中间执行而不退出当前序列，且 `osc_dispatch` 结束后的状态由 `vte` 管理）。任何新加的热路径都应跑过 `sgr_and_scroll_fast_paths_match_per_byte_parse_exactly` 级别的随机切片 Fuzz。
6. **任何影响绝对行号的操作都必须同步 4 个消费者**：
   - 前端淘汰 `n` 行 → 统一调 [`shift_top_lines(n)`](../../src/terminal/mod.rs#L503)（同步 `evicted_lines`、`blocks`、`marks`、`frame_top`）。
   - 结构破坏（列宽变 Reflow、alt 屏切换、清屏/清回滚、RIS）→ 调 [`invalidate_selection()`](../../src/terminal/mod.rs#L497) 递增 `selection_epoch`。
7. **`Pty::Drop` 的关闭顺序不可颠倒**：必须先 `hangup()`（利用仍存活的 `master` 做 `tcgetpgrp` 取前台进程组），再 `shutdown.store(true, Release)`，最后向 `shutdown_tx` 写 1 字节唤醒 `poll(-1)`。
8. **缩放与分屏操作需尊重 Zoom 不变量**：拒绝的 `split` / `resize_dir` 绝不能先清 `tab.zoomed`；而在缩放态调用 `focus_pane` 切换焦点时，必须在 `unzoom` 后立即用 `last_layout` 调 `resize_to`，否则终端与 PTY 的列数会停留在全屏尺寸。
9. **`wake_pending` 必须在第二次 `try_recv()` 之前清零**：见 [`Pty::try_read`](../../src/pty.rs#L533-L538)。反过来写会在极高并发下造成最后一块输出永久停留在 channel 中无人唤醒。

---

## 13. 扩展指南

### 13.1 如何新增一条转义序列（CSI / OSC / DEC 私有模式）

1. **在 `Terminal` 增加状态与操作方法**：
   - 核心光标/网格状态放 [terminal/mod.rs](../../src/terminal/mod.rs)；辅助协议/模式/查询放 [terminal/extras.rs](../../src/terminal/extras.rs)；语义标记放 [terminal/semantic.rs](../../src/terminal/semantic.rs)。
   - 若涉及向子进程回包，使用 [`Terminal::queue_response`](../../src/terminal/extras.rs#L464)（受 1024 上限保护），无需手动写 PTY，`WindowManager::flush_all_responses` 会在解析后自动刷出。
   - 若影响外观，确保 `Terminal::content_gen()` 或 `grid.mark_row_dirty()` / `mark_all_dirty()` 能感知变化；若在 `RIS`（`ESC c`）或 `DECSTR`（`CSI ! p`）下应复位，同步更新 [`Terminal::reset`](../../src/terminal/mod.rs#L1372) 与 [`Terminal::soft_reset`](../../src/terminal/extras.rs#L472)。
2. **在 `AnsiHandler` 注册分发**：
   - CSI 在 [`csi_dispatch`](../../src/terminal/ansi.rs#L72) 按 `(intermediates, action)` 添加分支；
   - DEC 私有模式在 [`set_dec_modes`](../../src/terminal/ansi.rs#L347) 添加分支，**同时**在 [`dec_mode_status`](../../src/terminal/extras.rs#L432) 登记 DECRQM 查询返回值（`1`=set / `2`=reset），让现代 TUI 能探测支持度；
   - OSC 在 [`osc_dispatch`](../../src/terminal/ansi.rs#L284) 或 [`handle_osc_extra`](../../src/terminal/extras.rs#L337) 添加分支（注意载荷含分号时用 `params[k..].join(&b';')` 拼回，且回复沿用 `bell_terminated` 终止符）。
3. **检查是否影响 Fastpath**：只有新序列改变可打印 ASCII 的写入语义（类似 `insert_mode` 或 `Charset::LineDrawing`）时，才需要把条件加入 [`Terminal::ascii_fast_ok`](../../src/terminal/fastpath.rs#L16)。
4. **补充单元测试**：在 [terminal/tests.rs](../../src/terminal/tests.rs) 或对应子模块用 `vte::Parser` + `AnsiHandler` 编写正向、异常参数与分片边界测试。

### 13.2 如何新增一种 `PtyKind` 后端（例如容器 Exec / 串口 / 内存 Pipe）

1. **实现后端结构体**：参照 [`Pty`](../../src/pty.rs#L146) 与 `SshPty` 的契约：
   - 后台读取线程推入**有界** `mpsc::sync_channel<Vec<u8>>` 并在从空转非空时调用 `Waker`（通过 `wake_pending` 合并唤醒）；
   - `write(&mut self, data: &[u8])` 必须**永不阻塞 UI 主线程**，交由后台线程写并在超限（建议对齐 4 MiB）时丢弃并经 `take_write_error()` 上报；
   - `Drop` 必须无条件唤醒并终止所有后台线程（不依赖远端 EOF）。
2. **扩展 [`PtyKind`](../../src/window/pane.rs#L159)**：添加新枚举变体，并在 `impl PtyKind` 的全部 7 个转发方法（`try_read`、`return_buf`、`exit_status`、`shell_and_foreground`、`write`、`take_write_error`、`resize_with_pixels`）中补齐分支。
3. **接入创建入口与 CWD 策略**：
   - 在 [`Pane`](../../src/window/pane.rs#L284) 添加构造函数（类似 `Pane::from_ssh`），并在 [`WindowManager`](../../src/window/manager.rs#L668) 添加建 Tab/Split 方法（记得应用 `scrollback_lines`、`reported_colors` 并调用 `size_new_tab`）；
   - 在 [`WindowManager::active_local_cwd`](../../src/window/manager.rs#L186) 与 [`split_active`](../../src/window/manager.rs#L347) 明确该后端的 OSC 7 路径是否能在本地复用（远端/容器路径应返回 `None`）。

### 13.3 如何扩展键盘编码协议特性（如新增 Kitty 标志位或新键位映射）

1. **协议状态位**：若新增 Kitty flag 位，先放宽 [`extras.rs`](../../src/terminal/extras.rs#L155) 中 `kitty_push` / `kitty_set` 的掩码（目前为 `flags & 0x1f`，覆盖 bit 0..=4），确保 `CSI ? u` 查询能如实回报新标志。
2. **补充 `KeyInput` 视图字段**：若新特性需要 winit 额外信息（例如 Lock 修饰键 CapsLock / NumLock 状态），扩展 [`KeyInput`](../../src/input.rs#L125) 与 [`key_input`](../../src/input.rs#L243)，保持 `KeyInput` 为零平台依赖的纯数据结构。
3. **更新编码器与黄金测试**：在 [`encode_kitty`](../../src/input.rs#L845)（及 [`csi_u`](../../src/input.rs#L815)）或 [`encode_legacy`](../../src/input.rs#L718) 实现新规则，并在 [input.rs](../../src/input.rs#L959) 的单元测试中按 `enc(&..., &kopts(...))` 形式补充黄金字节序列回归测试，覆盖 Press/Repeat/Release、修饰键组合与 macOS `OptionAsMeta` 边界。
