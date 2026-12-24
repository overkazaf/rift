# 工具生态、网络/SSH/浏览器、WASM 插件与对抗性测试

> 本文深入剖析 Rift 的四大外围与保障子系统：**开发者工具生态**（`src/tools/`，40 个子模块、约 25.3k 行）、**网络与内嵌视图**（`src/network/`，SSH 与 WebView 浏览器，约 4.2k 行）、**WASM 插件沙盒**（`src/plugin/` 与 `examples/hello_plugin/`，约 0.8k 行），以及**仅测试对抗性审查框架**（`src/audit/`，11 个审查模块、约 2.8k 行）。这四部分共享同一套核心工程哲学：**UI 主线程绝不阻塞**（通过 `BgTask`、`SshPty` 后台 Tokio、预算化工作线程与 `wake()` 协同）、**安全边界默认失败关闭**（`exec_preview` 截断即告警、`known_hosts` 拒绝 MITM 与 I/O 错误失败关闭、WebView 导航协议白名单、WASM 燃料+内存双重限额、外发与审计强制脱敏），以及**核心逻辑纯函数化以便无窗口确定性验证**。

---

## 1. 模块全景图与文件映射

| 路径 | 职责 | 行数 (约) |
|---|---|---:|
| [src/tools/mod.rs](../../src/tools/mod.rs) | 导出全部 40 个内置开发者工具模块 | 40 |
| [src/tools/exec_preview.rs](../../src/tools/exec_preview.rs) + [exec_preview/](../../src/tools/exec_preview/) | Preview-Then-Accept 危险命令拦截、`shell_parse` 词法语法解析、`rules` 安全规则、`analysis` 预算化探测 | 3,900 |
| [src/tools/command_palette.rs](../../src/tools/command_palette.rs) + [fuzzy.rs](../../src/tools/fuzzy.rs) | Cmd+P 命令面板（DP 模糊匹配、Frecency 衰减、9 种参数化前缀）与轻量贪心模糊匹配器 | 2,550 |
| [src/tools/tutorial/](../../src/tools/tutorial/mod.rs) | 交互式教程与 `.cast` 播放器（6 文件：格式、生成器、键位解析、状态机、UI、100MiB/500k 事件防护） | 3,260 |
| [src/tools/session.rs](../../src/tools/session.rs) | 多窗口/标签/分屏与工作流队列的手写 JSON 持久化（CJK 双宽保真 + 软链安全 `fsync` 原子落盘） | 1,410 |
| [src/tools/regex_playground.rs](../../src/tools/regex_playground.rs) | 实时正则实验面板（CJK 单元格宽度对齐）与自研受限正则引擎 | 1,350 |
| [src/tools/search.rs](../../src/tools/search.rs) | 回滚区搜索浮层（单元格级软换行拼接、有界 Thompson NFA 正则 VM） | 1,080 |
| [src/tools/hud.rs](../../src/tools/hud.rs) | 实时系统状态 HUD（CPU/内存/磁盘/Git 异步采样与火花线） | 800 |
| [src/tools/history.rs](../../src/tools/history.rs) | 跨 Shell（zsh/bash/fish）命令历史异步加载与搜索面板 | 788 |
| [src/tools/secret_mask.rs](../../src/tools/secret_mask.rs) | 7 阶段线性时间敏感信息脱敏（AI/MCP/审计/屏幕共用，覆盖内嵌引号 Cookie/Digest、短 JSON 密钥与 PEM 尾） | 875 |
| [src/tools/blocks.rs](../../src/tools/blocks.rs) + [error_detect.rs](../../src/tools/error_detect.rs) | OSC 133/633 精确命令块状态机（含启发式回退）与 10 类错误模式检测 | 955 |
| [src/tools/bg_cmd.rs](../../src/tools/bg_cmd.rs) | 通用后台子进程与单飞异步任务框架（`CmdSpec`、`BgTask<T>`、`BgCmdRunner`） | 557 |
| [src/tools/port_dashboard.rs](../../src/tools/port_dashboard.rs) · [cicd.rs](../../src/tools/cicd.rs) · [git_panel.rs](../../src/tools/git_panel.rs) · [docker_panel.rs](../../src/tools/docker_panel.rs) · [file_manager.rs](../../src/tools/file_manager.rs) · [process_tree.rs](../../src/tools/process_tree.rs) · [network_monitor.rs](../../src/tools/network_monitor.rs) · [heatmap.rs](../../src/tools/heatmap.rs) · [system_info.rs](../../src/tools/system_info.rs) · [ssh_tunnel.rs](../../src/tools/ssh_tunnel.rs) | 基于 `BgTask` 的异步轮询开发者面板（其中 `ssh_tunnel` 为预置数据结构模块，其余 9 个均已接入快捷键/命令面板） | 3,900 |
| [src/tools/timewarp.rs](../../src/tools/timewarp.rs) + [recording.rs](../../src/tools/recording.rs) | 行级结构共享终端时间回溯快照与 Asciinema v2 会话录制/回放（100MiB/500k 事件加载上限） | 920 |
| [src/tools/audit.rs](../../src/tools/audit.rs) · [notify.rs](../../src/tools/notify.rs) · [url_detect.rs](../../src/tools/url_detect.rs) · [sync_input.rs](../../src/tools/sync_input.rs) | 审计日志（10 MiB 轮转）、桌面通知、安全 URL 识别与多窗格输入广播 | 632 |
| 其余 11 个轻量工具 | `chart`、`snippet`（0600 落盘）、`teaching`、`compare`、`splash`、`codec`（严格 Base64 填充校验）、`alias_suggest`、`env_detect`、`diff`、`hex`、`cmd_timer` | 1,550 |
| [src/network/ssh/](../../src/network/ssh/mod.rs) | 原生 `russh` + 单线程 Tokio SSH 客户端（`SshPty`、自研 OpenSSH `known_hosts`、`SshDialog`、密码零化） | 1,920 |
| [src/network/browser/](../../src/network/browser/mod.rs) + [webview.rs](../../src/network/webview.rs) + [webview_dialog.rs](../../src/network/webview_dialog.rs) | `wry` 内嵌浏览器（导航协议白名单）、三栏停靠几何、自绘工具栏、智能 URL 解析与 CJK 对齐地址栏 | 2,320 |
| [src/plugin/](../../src/plugin/mod.rs) + [examples/hello_plugin/](../../examples/hello_plugin/src/lib.rs) | `wasmtime` 49 插件宿主、6 个 `rift` 宿主函数、燃料与内存沙盒、示例插件 | 790 |
| [src/audit/](../../src/audit/mod.rs) | 仅测试对抗性审查套件（`Soft` 收集器 + 11 个专项审查模块） | 2,788 |

---

## 2. 开发者工具生态（`src/tools/`）

### 2.1 全量 40 工具分类与架构全景

`src/tools/` 是 Rift 最大的功能目录（约 23.1k 行），涵盖 40 个子模块。从运行方式看，它们分化为六大类：**安全拦截与脱敏**、**交互导航与搜索**、**异步后台轮询面板**、**回溯/录制与交互教程**、**终端流感知与块/错误分析**，以及**无状态/纯数据辅助工具**。

```mermaid
flowchart TD
    Root["src/tools/ (40 模块 · ~23.1k LOC)"]

    Root --> G1["1. 安全防护与审计"]
    G1 --> T1["exec_preview/<br/>Shell 解析 + 危险规则 + 预算分析"]
    G1 --> T2["secret_mask.rs<br/>7 阶段线性脱敏"]
    G1 --> T3["audit.rs<br/>0600 审计日志 + 10MiB 轮转"]

    Root --> G2["2. 导航与检索引擎"]
    G2 --> T4["command_palette.rs + fuzzy.rs<br/>DP 模糊匹配 + Frecency"]
    G2 --> T5["search.rs<br/>单元格软换行搜索 + Thompson NFA"]
    G2 --> T6["history.rs + file_manager.rs + snippet.rs<br/>历史 / 文件 / 代码片段"]

    Root --> G3["3. 异步后台轮询面板 (BgTask)"]
    G3 --> T7["bg_cmd.rs<br/>进程组隔离 + 单飞代际 + WakeOnDrop"]
    G3 --> T8["系统与网络<br/>hud · system_info · process_tree<br/>port_dashboard · network_monitor · ssh_tunnel"]
    G3 --> T9["开发与运维<br/>git_panel · docker_panel · cicd · heatmap"]

    Root --> G4["4. 时间回溯、录制与教程"]
    G4 --> T10["timewarp.rs<br/>Arc 行共享快照池 (16MiB)"]
    G4 --> T11["recording.rs<br/>Asciinema v2 录制/回放 (100MiB)"]
    G4 --> T12["tutorial/<br/>8 个内置 Demo + 隔离 Inert World"]

    Root --> G5["5. 流感知与协同"]
    G5 --> T13["blocks.rs + error_detect.rs<br/>OSC 133/633 块状态机 + 10 类报错"]
    G5 --> T14["url_detect.rs · notify.rs · sync_input.rs<br/>安全外链 · 桌面通知 · 输入广播"]

    Root --> G6["6. 数据处理与辅助"]
    G6 --> T15["session.rs · regex_playground.rs · compare.rs · diff.rs<br/>chart.rs · codec.rs · hex.rs · env_detect.rs<br/>alias_suggest.rs · cmd_timer.rs · teaching.rs · splash.rs"]
```

下表列出全部 40 个模块的精确定位与归类（行数均由 `wc -l` 统计）：

| 分类 | 模块文件 | 行数 | 核心类型 / 入口 | 职责与实现要点 |
|---|---|---:|---|---|
| 安全防护 | [exec_preview.rs](../../src/tools/exec_preview.rs) + [exec_preview/](../../src/tools/exec_preview/) | 3,256 | `ExecPreview` · `Severity` · `flatten_commands` | 危险命令回车前拦截；也向 Autopilot 暴露 `FlatCmd` 视图 |
| 安全防护 | [secret_mask.rs](../../src/tools/secret_mask.rs) | 650 | `SecretMasker` · `redact` | 7 阶段线性脱敏，供 AI 外发、MCP、审计与渲染复用 |
| 安全防护 | [audit.rs](../../src/tools/audit.rs) | 257 | `AuditLog` | `0600` 权限记录命令与去 ANSI 输出，超 10 MiB 轮转至 `.1` |
| 导航检索 | [command_palette.rs](../../src/tools/command_palette.rs) | 2,473 | `CommandPalette` · `History` · `ParamKind` | Cmd+P 启动器：DP 模糊对齐 + Frecency + 9 种参数化指令 |
| 导航检索 | [fuzzy.rs](../../src/tools/fuzzy.rs) | 77 | `FuzzyMatcher` · `FuzzyMatch` | 轻量贪心子序列匹配器（与 Palette 的 DP 匹配分离） |
| 导航检索 | [search.rs](../../src/tools/search.rs) | 1,080 | `SearchOverlay` · `MiniRegex` | 回滚区与屏幕单元格搜索，支持软换行拼接与受限正则 VM |
| 导航检索 | [history.rs](../../src/tools/history.rs) | 788 | `HistorySearch` · `HistoryEntry` | 异步读取 zsh/bash/fish 历史（支持 zsh unmetafy 解码） |
| 导航检索 | [file_manager.rs](../../src/tools/file_manager.rs) | 372 | `FileManager` | 基于 `BgTask` 的异步目录浏览器与路径插入 |
| 导航检索 | [snippet.rs](../../src/tools/snippet.rs) | 203 | `SnippetManager` · `Snippet` | 常用命令模板管理与检索 |
| 异步基座 | [bg_cmd.rs](../../src/tools/bg_cmd.rs) | 557 | `CmdSpec` · `run_spec_cancel` · `BgTask<T>` | 独立进程组子进程执行、单飞代际去重与 `wake()` 通知 |
| 异步面板 | [hud.rs](../../src/tools/hud.rs) | 801 | `Hud` · `HudData` | 2 秒周期异步采样 CPU/内存/负载/磁盘/Git，保留 40 点火花线 |
| 异步面板 | [port_dashboard.rs](../../src/tools/port_dashboard.rs) | 550 | `PortDashboard` · `kill_pid` | `lsof` / `ss` 探测监听端口（8s 超时），支持面板内安全杀进程 |
| 异步面板 | [cicd.rs](../../src/tools/cicd.rs) | 544 | `CicdPanel` · `CiRun` | 调用 `gh` / `glab` 拉取 CI 运行状态（10s 超时） |
| 异步面板 | [git_panel.rs](../../src/tools/git_panel.rs) | 427 | `GitPanel` · `GitInfo` | 追踪活动窗格 CWD，异步执行 `git` 状态/分支/日志（5s 超时） |
| 异步面板 | [docker_panel.rs](../../src/tools/docker_panel.rs) | 413 | `DockerPanel` · `DockerAction` | `docker ps` / `images` 异步展示与启停动作（8s 超时） |
| 异步面板 | [process_tree.rs](../../src/tools/process_tree.rs) | 339 | `ProcessTree` · `ProcessInfo` | `ps` 异步抓取进程树并围绕当前 `shell_pid` 高亮（5s 超时） |
| 异步面板 | [network_monitor.rs](../../src/tools/network_monitor.rs) | 257 | `NetworkMonitor` · `NetConnection` | `netstat` 异步拉取活跃连接表（8s 超时） |
| 异步面板 | [heatmap.rs](../../src/tools/heatmap.rs) | 252 | `Heatmap` | 异步解析 Shell 历史绘制命令频次/时段热力图 |
| 异步面板 | [system_info.rs](../../src/tools/system_info.rs) | 225 | `SystemInfo` | 异步采集 OS/内核/硬件/工具链环境信息（5s 超时） |
| 异步面板 | [ssh_tunnel.rs](../../src/tools/ssh_tunnel.rs) | 210 | `SshTunnelView` · `TunnelInfo` | 异步 `lsof -i -n -P` 扫描本机 `ssh` `LISTEN` 隧道（8s 超时） |
| 回溯教程 | [timewarp.rs](../../src/tools/timewarp.rs) | 415 | `TimeWarp` · `TimeWarpBrowser` | FNV-1a 行哈希去重 + `Arc<[Cell]>` 结构共享快照（上限 16 MiB） |
| 回溯教程 | [recording.rs](../../src/tools/recording.rs) | 473 | `Recorder` · `Player` | Asciinema v2 录制（100 MiB 上限、分片 UTF-8 缓冲）与回放 |
| 回溯教程 | [tutorial/](../../src/tools/tutorial/mod.rs) | 3,218 | `TutorialUi` · `Player` · `World` · `Cast` | 8 个内置交互 Demo + 外部 `.cast` 回放，`PtyKind::Inert` 零风险 |
| 流感知 | [blocks.rs](../../src/tools/blocks.rs) | 593 | `BlockManager` · `CommandBlock` · `FinishedCommand` | OSC 133;A/B/C/D + OSC 633;E 精确块追踪与启发式回退 |
| 流感知 | [error_detect.rs](../../src/tools/error_detect.rs) | 353 | `ErrorDetector` · `ErrorNotification` | 10 类语言/系统错误零正则检测、2s 去重冷却与懒上下文提取 |
| 流感知 | [url_detect.rs](../../src/tools/url_detect.rs) | 183 | `detect_urls` · `is_safe_open_url` · `open_url` | 括号配对/CJK 标点截断 URL 提取 + 严格 http(s) 安全打开 |
| 流感知 | [notify.rs](../../src/tools/notify.rs) | 149 | `Notifier` | 长命令完成桌面通知（仅在窗格不可见时触发，防命令注入与僵尸进程） |
| 流感知 | [sync_input.rs](../../src/tools/sync_input.rs) | 43 | `SyncInput` | 多窗格输入同步集合数据结构（配合 `app.win.broadcast` 使用） |
| 流感知 | [cmd_timer.rs](../../src/tools/cmd_timer.rs) | 38 | `CommandTimer` | 轻量级命令耗时计时器 |
| 会话数据 | [session.rs](../../src/tools/session.rs) | 1,330 | `SessionFile` · `WindowSession` · `write_atomic` | 手写 JSON 序列化多窗口布局/CWD/工作流队列并原子写盘 |
| 辅助工具 | [regex_playground.rs](../../src/tools/regex_playground.rs) | 1,322 | `RegexPlayground` · `is_match` | 交互式正则调试面板（支持标志位切换与高亮） |
| 辅助工具 | [chart.rs](../../src/tools/chart.rs) | 248 | `DataDetector` · `ChartRenderer` | 终端表格/键值数值自动识别与柱状图/火花线渲染 |
| 辅助工具 | [teaching.rs](../../src/tools/teaching.rs) | 188 | `TeachingMode` | 教学模式：提交命令后后台调用 LLM 解释原理 |
| 辅助工具 | [compare.rs](../../src/tools/compare.rs) | 178 | `CompareView` | 多窗格输出并排差异对比覆盖层 |
| 辅助工具 | [splash.rs](../../src/tools/splash.rs) | 142 | `generate_splash` | 启动欢迎艺术字生成器 |
| 辅助工具 | [codec.rs](../../src/tools/codec.rs) | 134 | `base64_*` · `url_*` · `hex_*` | 零依赖 Base64 / URL / Hex 编解码器 |
| 辅助工具 | [alias_suggest.rs](../../src/tools/alias_suggest.rs) | 78 | `AliasSuggestor` | 追踪高频重复命令并建议 shell alias |
| 辅助工具 | [env_detect.rs](../../src/tools/env_detect.rs) | 72 | `DetectedEnv` · `detect` | 探测目录内项目工具链（Rust/Node/Python/Go 等） |
| 辅助工具 | [diff.rs](../../src/tools/diff.rs) | 67 | `diff` · `render_diff` | 行级 LCS 差异计算与 ANSI 渲染 |
| 辅助工具 | [hex.rs](../../src/tools/hex.rs) | 60 | `hex_dump` | 二进制数据经典十六进制 + ASCII 转储 |

---

### 2.2 `exec_preview/`：Preview-Then-Accept 危险命令拦截引擎

`exec_preview/` 是 Rift 的核心安全门禁，由 [exec_preview.rs](../../src/tools/exec_preview.rs)、[shell_parse.rs](../../src/tools/exec_preview/shell_parse.rs)、[rules.rs](../../src/tools/exec_preview/rules.rs) 和 [analysis.rs](../../src/tools/exec_preview/analysis.rs) 构成。

**核心设计原理（为什么不会破坏真实终端语义）**：Rift 不做本地行编辑模拟——用户键入的每个字符都已实时写入 PTY，停留在 Shell 的行编辑缓冲区中但尚未提交。当用户按下回车（`b"\r"` 或 Kitty 协议 `b"\x1b[13u"`）时，[src/app/shortcuts.rs](../../src/app/shortcuts.rs) 先从 `Terminal::pending_command_line()`（结合 OSC 133;B 标记）读取待提交命令，调用 `ExecPreview::check_for_enter(&cmd, cwd)`。若判定为危险：
- **拦截**：不发送 `\r`，将 `app.win.exec_preview` 设为可见（`OverlayLayer::BlockingModal`，禁止点击背景关闭），`exec_preview_pending` 置 `None`（若是由 History/Palette/Docker 面板发起的命令，则把命令字符串存入 `exec_preview_pending`）。
- **放行**：`Severity::Warning` 按 `Enter`/`Y` 放行；`Severity::Critical` 必须显式键入 `"yes"`（忽略大小写，最多 10 字母）再按 `Enter` 放行。确认后，对交互回车场景仅向 PTY 写入 `b"\r"`；对面板触发场景调用 `write_panel_command_now` 写入完整命令并提交。
- **取消**：按 `Esc`/`N` 直接关闭弹窗，PTY 毫发无损，命令行依然留在用户的 Shell 输入行中可供修改。

```mermaid
flowchart TD
    In1["用户在终端按 Enter<br/>shortcuts.rs: pending_command_line()"] --> TwoPass
    In2["面板触发运行命令<br/>overlays.rs: History / Palette / Docker"] --> TwoPass

    subgraph TwoPass["ExecPreview::check_for_enter (两阶段判定)"]
        P1["Pass 1: 快速静态分类 (Budget.enabled = false)<br/>零磁盘 I/O · 零子进程"] --> CheckInfo{"命中且 Severity != Info?"}
        CheckInfo -- "否 (安全或 Info 构建目录清理)" --> PassThrough["直接放行发送到 PTY"]
        CheckInfo -- "是 (Warning / Critical)" --> P2["Pass 2: 带实时影响分析 (Budget = 120ms)"]
    end

    subgraph Pipeline["核心分析管线"]
        Parse["shell_parse::parse<br/>MAX_CHARS=1MiB · MAX_DEPTH=8<br/>支持引号/转义/命令替换/管道/heredoc"] --> Resolve["rules::resolve 剥壳 (最多 16 层)<br/>sudo/doas/pkexec/env/xargs/timeout/sh -c/eval"]
        Resolve --> Eval["rules::evaluate (MAX_STEPS=4000)<br/>rm · find · dd · mkfs · git · kubectl · terraform<br/>docker · SQL · redis · mongo · 管道下载执行 · fork bomb"]
        Eval --> Ana["analysis.rs 后台探测 (共享 120ms 预算)<br/>scan_path (MAX_ENTRIES=500k, 不跟符号链接)<br/>git (2s TTL 缓存, GIT_TERMINAL_PROMPT=0)"]
    end

    P2 --> Parse
    Ana --> Sev{"聚合最高 Severity<br/>impacts 截断至最多 8 条"}
    Sev -- "Warning" --> ModalW["BlockingModal (WARNING)<br/>Enter / Y 确认 · Esc / N 取消"]
    Sev -- "Critical" --> ModalC["BlockingModal (CRITICAL)<br/>必须输入 yes + Enter · Esc 取消"]
    ModalW -- "Execute" --> SendCR["发送 \\r 或 write_panel_command_now"]
    ModalC -- "Execute" --> SendCR
    ModalW -- "Cancel" --> Keep["保留命令行不发送"]
    ModalC -- "Cancel" --> Keep
```

**关键工程权衡与反绕过机制**：
1. **两阶段避免热路径抖动**：常规命令（如 `ls`）和构建产物清理（如 `rm -rf target` 被归为 `Severity::Info`）在 Pass 1 即被快速跳过，绝不启动 `rift-preview-scan` 或 `rift-preview-git` 线程。
2. **绝不阻塞 UI 线程的严格时间预算**：[analysis.rs](../../src/tools/exec_preview/analysis.rs) 定义 `BUDGET_MS = 120`，甚至连首次 `symlink_metadata` 都放入 `rift-preview-scan` 后台线程执行（防止卡死的 NFS/FUSE/iCloud 挂载冻住主线程）；目录遍历每 256 项检查一次 `deadline` 与 `MAX_ENTRIES = 500_000`，超时即返回已观测到的下界 `Scan::Dir { entries: seen, complete: false }`。Git 探测先通过纯文件系统 `looks_like_git_repo` 向上检查最多 32 层 `.git`，非仓库直接跳过，并通过 `GIT_TERMINAL_PROMPT=0` + `GIT_OPTIONAL_LOCKS=0` + `--no-optional-locks` 避免触发凭据交互或索引锁冲突，结果缓存 `GIT_CACHE_TTL = 2s`。
3. **Fail-Closed 与纵深反混淆**：`shell_parse` 还原 `\rm`、`r\m`、`'r'm`、ANSI-C `$'...'`（含八进制 `\162\155` 与 `\u`/`\U` 转义），**并递归解析嵌套在 `${...}` 参数展开、`$((...))` 算术展开与非引号 Heredoc 正文中的 `$(...)` / `` `...` `` 命令替换**；`rules` 进一步剥离并评估 `sh -c`/`fish -C`/`env -S`/`time -o`、shell 标准输入（`sh <<< "..."`、heredoc `sh <<EOF`、`echo/printf "..." | sh` 以及任意未知上游 `| sh` 告警）、`xargs`（含 `shred`/`truncate`/`chmod` 与 `--process-slot-var`）、`chmod`/`chown --reference` 与 `-rwx` 模式串、`git -C`/`--work-tree`/`reset --har*`/`switch -f`/`checkout -B`。若输入超过 `MAX_CHARS = 1 << 20` 或嵌套深度超过 `MAX_DEPTH = 8`，`Script::truncated` 置 `true`，规则引擎直接发射 `Severity::Warning`（失败关闭）。
4. **策略引擎共享基础**：`exec_preview::flatten_commands()` 复用同一套 `shell_parse` + `resolve` 管线，输出 `Flat { cmds: Vec<FlatCmd>, fork_bomb, truncated }`（同时提取输出重定向 `writes` 与输入重定向 `reads`），供 `agents::autopilot` 的安全策略引擎复用，保证人工回车拦截与代理自动审批遵循同一套 Shell 语义。

---

### 2.3 `command_palette.rs` 与 `fuzzy.rs`：模糊匹配与 Frecency 排序

Rift 在工具层保留了两套模糊匹配实现，分工明确：
- [src/tools/fuzzy.rs](../../src/tools/fuzzy.rs)：77 行的轻量贪心子序列扫描器（`FuzzyMatcher`），连续匹配 +3、词边界 +5、大小写精确 +1，适合极简列表快速过滤。
- [src/tools/command_palette.rs](../../src/tools/command_palette.rs)：面向 Cmd+P 全局启动器的**动态规划（DP）最优对齐匹配器** `fuzzy_match` + **Frecency（频率 × 时效）历史融合排序**。

```mermaid
flowchart LR
    Input["用户输入 query"] --> Parse{"解析参数前缀<br/>ParamKind"}

    Parse -- "theme / font / open / ssh / cd<br/>model / agent / &gt; / ?" --> Param["param_hits()<br/>动态枚举主题 / 字号 / 本地与云端模型<br/>已保存 SSH 主机 / 代理启动模板"]
    Parse -- "空查询" --> Empty["空态分段视图<br/>Recent (最多 5 项, frecency >= 1.0)<br/>+ 按 Category::ORDER 全部分组"]
    Parse -- "普通查询" --> Prefilter["O(N) 贪心可行性预检<br/>剔除不可能匹配项"]

    Prefilter --> DP["O(M×N) DP 最优对齐评分<br/>SCORE_MATCH=16 · BONUS_WORD=30<br/>BONUS_CAMEL=24 · BONUS_PREFIX=24<br/>BONUS_CONSEC=22 · GAP_OPEN=4 · GAP_EXT=1<br/>LEADING_PENALTY_CAP=5 · 短串优先 -n/4"]
    DP --> Frec["Frecency 历史加成<br/>ln(1+count) × 20 × 0.5^(age_days / 3.0)<br/>上限截断 FRECENCY_BLEND_CAP = 40.0"]
    Frec --> Sort["按 (fuzzy_score + frecency_bonus) 降序<br/>同分按静态注册顺序 tie-break"]
    Param --> Render["UI Kit 渲染 + 高亮匹配字符 indices"]
    Empty --> Render
    Sort --> Render
```

**为什么不用贪心而用 DP，为什么要封顶 Frecency？**
- 贪心扫描在 `"nt"` 匹配 `"Network Monitor"` 时可能过早匹配到首个 `t`，错过更优的词首位置；DP 表 `score[m * n]` + 回溯表 `from[m * n]` 能保证找到全局最高分对齐及精确高亮下标 `indices`，且通过前置 `O(N)` 线性可行性检查跳过绝大多数不匹配项。
- Frecency 持久化在 `~/.config/rift/palette_history`（TSV 格式 `count\tlast_used\tid`，上限 `HISTORY_MAX = 200`，满时淘汰最久未用项），半衰期 `HALF_LIFE_DAYS = 3.0` 天。加成硬封顶 `FRECENCY_BLEND_CAP = 40.0`，确保高频旧项不会压过精确前缀命中。
- **稳定性不变量**：动态生成的标签切换项（`tab-dyn:{i}`）与升级项（`upgrade-dyn:`）以及模板占位项（`PaletteAction::Template`）明确排除在 Frecency 记录与 `Recent` 分组之外，防止按索引变化的临时 ID 污染历史权重。

---

### 2.4 `search.rs`：单元格级软换行搜索与有界正则 VM

[src/tools/search.rs](../../src/tools/search.rs) 负责 Cmd+F / Ctrl+Shift+F 回滚区搜索，解决终端搜索最容易出错的三个难题：**宽字符列偏移**、**跨行软换行断词**与**正则 ReDoS 冻结 UI**。

- **单元格坐标系而非字符串字节**：遍历 `scrollback` 与 `grid` 时直接操作 `Cell`，跳过宽字符占位符 `cell.c == '\0'`，并维护 `pos: Vec<(row, col_start, col_end)>` 将逻辑字符索引精确映射回终端单元格区间。大小写折叠采用 `fold(c)` 只取 Unicode 小写首字符，保证 1:1 字符数不变，避免类似 `İ` 展开导致高亮列错位。
- **软换行拼接**：若行尾 `Cell::wrap()` 为真，循环将后续物理行拼入同一逻辑行再匹配；跨行命中记在起始行并高亮至行尾。正则模式下裁剪逻辑行尾部空白单元格，使 `$` 锚点语义符合直觉。
- **自研有界 Thompson NFA 虚拟机（`MiniRegex`）**：Rift 零 `regex` crate 依赖，内置基于字节码（`Char`/`Any`/`Class`/`StartAnchor`/`EndAnchor`/`Jmp`/`Split`/`Match`）的锁步 NFA 状态机（类似 Russ Cox 经典算法），并施加四道硬上限：`MAX_RE_DEPTH = 64`、`MAX_RE_INSTS = 4_096`、`MAX_SEARCH_STEPS = 2_000_000`、`MAX_SEARCH_MATCHES = 50_000`，彻底杜绝指数回溯卡死。
- **O(log M) 渲染高亮**：`matches` 严格按绝对行号升序排列，渲染器通过 `visible_matches(view_min_abs, view_max_abs)` 使用两次 `partition_point` 二分切出当前视口内的命中切片。

---

### 2.5 `timewarp.rs` 与 `recording.rs`：时间回溯与 Asciinema v2 录制

终端状态回溯（内存热快照）与会话录制（磁盘持久化 `.cast`）形成互补的双通道架构：

```mermaid
flowchart LR
    subgraph TW["TimeWarp (内存实时快照 · timewarp.rs)"]
        Grid["Terminal Grid<br/>min_interval = 100ms"] --> Hash["FNV-1a 64-bit hash_row()<br/>覆盖 c / fg / bg / attr / wrap / spacer / extra_id"]
        Hash --> Dedup{"整帧与上一帧<br/>完全相同?"}
        Dedup -- "是" --> Skip["零分配跳过"]
        Dedup -- "否" --> Pool["intern_row(): row_pool<br/>HashMap(u64 -> Vec Weak Cell Slice)"]
        Pool --> Snap["Snapshot: Vec Arc Cell Slice<br/>+ OnceLock 懒物化 Vec Vec Cell"]
        Snap --> Evict["双限淘汰 enforce_limits()<br/>max_snapshots 与 16 MiB 内存上限<br/>每 32 次淘汰或桶>4096 清理死 Weak"]
    end

    subgraph Rec["Recorder (Asciinema v2 · recording.rs)"]
        PTYOut["PTY 输出流 'o'"] --> CarryO["carry[0] + take_utf8()"]
        PTYIn["用户输入流 'i'"] --> CarryI["carry[1] + take_utf8()"]
        CarryO --> Esc["escape_json_str()<br/>写 [elapsed, kind, text]"]
        CarryI --> Esc
        Esc --> File["0700 目录 / 0600 .cast 文件<br/>DEFAULT_MAX_RECORDING_BYTES = 100 MiB"]
    end
```

- **TimeWarp 内存工程技巧**（[timewarp.rs](../../src/tools/timewarp.rs)）：常规终端每次刷新往往只改动 1–2 行。`TimeWarp` 对每行计算 FNV-1a 哈希并在 `row_pool` 中查找已有 `Weak<[Cell]>`，未变行直接复用同一 `Arc<[Cell]>`（测试 `shares_unchanged_rows_and_skips_identical_frames` 校验指针相等）。更巧妙的是，通过增量维护 `unique_row_bytes`（仅在新建 `Arc` 时加、逐个 `drop(arc)` 且 `Arc::strong_count(&arc) == 1` 时减）、`meta_bytes` 与 `materialized_bytes: AtomicUsize`，使 `memory_bytes()` 达到 **O(1)**；同时将旧版 API 所需的 `Vec<Vec<Cell>>` 推迟到真正调用 `get()` 浏览历史帧时才由 `OnceLock` 懒物化，平时抓帧零多余拷贝。
- **Asciinema v2 录制细节**（[recording.rs](../../src/tools/recording.rs)）：目录通过 `default_recording_dir()` 定位到用户数据目录而非相对 CWD（防止 macOS 从 `/Applications/Rift.app` 启动时 CWD 为 `/` 报错），强制 `0o700` 目录与 `0o600` 文件权限，默认硬限 `DEFAULT_MAX_RECORDING_BYTES = 100 MiB` 防止 `yes` 输出撑爆磁盘。因为 PTY 分块读取可能把一个多字节 UTF-8 字符劈成两半，输出流与输入流各自持有 `carry: [Vec<u8>; 2]`，经 `take_utf8` 只刷出完整合法前缀，残余尾字节留待下一事件拼接，`finish()` 时用 `U+FFFD` 冲刷尾部残余字节。

---

### 2.6 `tutorial/`：隔离沙盒世界与交互式教程状态机

[src/tools/tutorial/](../../src/tools/tutorial/mod.rs) 扩展了 Asciinema v2 格式：保留 `"o"`（终端输出），在解析期**直接丢弃 `"i"`（输入事件）**，并赋予标准 `"m"`（marker）事件以结构化前缀（`caption:`、`key:`、`pane:`、`tab:`、`blocks:`、`ai:`、`ui:`）。仓库内置 8 个 Demo（`blocks`、`splits`、`ai`、`palette`、`preview`、`agents`、`tabs`、`time-warp`），通过 `include_str!` 编入二进制，并可播放任意外部 `.cast` 文件（`rift --demo <name|list|FILE.cast>`）。

```mermaid
stateDiagram-v2
    [*] --> Closed
    Closed --> PendingStartup : CLI rift --demo (for_first_window)
    Closed --> Picker : open_picker() / Help > Tutorials
    PendingStartup --> Playing : start_pending(cell) 首帧得知字号
    Picker --> Closed : Esc / q
    Picker --> Playing : Enter / Space / 数字键 1-8

    state Playing {
        [*] --> Running
        Running --> Paused : Space (toggle_pause)
        Paused --> Running : Space (toggle_pause)
        Running --> Finished : pos >= duration()
        Finished --> Running : Space / Enter / r (restart)
        Running --> Running : advance(dt<=250ms * speed) / 1,2,4,s 调速
        Paused --> Paused : Left/Right 步进 caption / Shift+方向 ±5s
    }

    Playing --> Picker : l (Outcome.List)
    Playing --> Playing : n (Outcome.Next 切换下一个 Demo)
    Playing --> Closed : Esc / q (Outcome.Exit)
```

**三大关键设计**：
1. **零 Shell 触达的隔离 `World`**（[player.rs](../../src/tools/tutorial/player.rs)）：`World` 复用真实 `WindowManager`、`BlocksUi`、`InlineAi`、`CommandPalette::with_parts(History::default(), None)`（绝不读写用户 Frecency）与 `ExecPreview::check_static`（绝不扫盘或起 `git`），但其中每个窗格均为 `Pane::scripted`（`PtyKind::Inert`），并清空 `terminal.response_queue`，确保任何恶意 `.cast` 都无法向真实 Shell 写入一字节。
2. **毫秒级精确 Seek**：向后跳转（`t < self.pos`）或字号变化时直接 `rebuild()` 重建空 `World` 并从 `t = 0` 经真实 VT 解析器重放至目标时间点（Demo 仅数 KB，耗时 <1ms）；命令块耗时直接由 Demo 时钟 `t - start` 计算，不受 CPU 快慢影响。帧步进 `tick()` 对 `dt` 封顶 `250ms`，防止窗口休眠唤醒后一次跳过半个教程。
3. **动态快捷键绑定与确定性生成**（[keys.rs](../../src/tools/tutorial/keys.rs)、[gen.rs](../../src/tools/tutorial/gen.rs)）：Demo 字幕不硬编码快捷键，而使用 `{key:split_right}`（查 `keymap::ACTIONS`）、`{key:@ask_inline}`（查 `FIXED` 表）或 `{key:=Tab}`（白名单 `LITERALS`），回放时按用户当前 `[keybindings]` 与操作系统实时渲染。测试模块 `gen.rs` 用 `Tape` 构造器按固定毫秒时钟生成全部 8 个 `.cast`，单测校验仓库文件逐字节一致（`RIFT_REGEN_DEMOS=1` 重新生成）。

---

### 2.7 `blocks.rs` 与 `error_detect.rs`：语义命令块与零分配错误检测

- **`BlockManager`**（[blocks.rs](../../src/tools/blocks.rs)）：支持双模式并自动升级。一旦终端收到任意 OSC 133 序列，`osc.seen` 置 `true`，此后完全信任精确的 Shell 集成标记并忽略启发式提示符检测：
  - `133;A` 记录提示符起始行 `prompt_line`；
  - `133;B` 记录输入起始坐标 `cmd_start`，同一行重复 `B`（如提示符重绘或同时加载了 iTerm2 脚本）覆写原值，后续行的 `B` 记入 `cont_starts`（支持多行 PS2 续行提示符）；
  - `633;E` 接收 Shell 显式上报的命令文本 `explicit`，优先级高于屏幕文本提取；
  - `133;C` 启动运行中块 `osc.running`（无配对 `B` 的重复 `C` 直接忽略，避免空回车或双脚本产生幽灵块）；
  - `133;D[;exit]` 封口并推入 `blocks`（上限 `MAX_BLOCKS = 2000`）与 `finished` 队列（上限 32 条，供 `Notifier::take_finished` 消费）。若运行期间遭遇 `clear` 清屏，`running_erased` 置 `true`，命令结束时不再在空白行上留下空壳块。
- **`ErrorDetector`**（[error_detect.rs](../../src/tools/error_detect.rs)）：内置 10 个零正则纯函数指针规则（`python_traceback`、`rust_panic`、`node_error`、`command_not_found`、`permission_denied`、`compilation_error`、`no_such_file`、`connection_refused`、`segfault`、`oom`）。在终端热路径上调用 `check_line_lazy(line, line_number, context_fn)`：仅当某条规则匹配**且**不在 `DEDUP_COOLDOWN = 2s` 同错冷却期内时，才调用闭包 `context_fn` 分配并拷贝周围上下文行，将非报错行的开销压至接近零。

---

### 2.8 `secret_mask.rs`：7 阶段线性脱敏与反误报设计

[src/tools/secret_mask.rs](../../src/tools/secret_mask.rs) 是全项目的凭据防泄漏关口，被 `ai::backend`（云端 LLM 外发）、`mcp::host`（向外部代理返回屏幕内容）、`tools::audit::AuditLog`（磁盘审计日志）与 `SecretMasker::mask_cow`（按需零拷贝写时复制）共同调用。

```mermaid
flowchart LR
    In["原始文本 input"] --> S1["1. redact_private_keys<br/>-----BEGIN ... PRIVATE KEY----- 至 END"]
    S1 --> S2["2. redact_url_creds<br/>scheme://user:PASS@host"]
    S2 --> S3["3. redact_headers<br/>Authorization / X-API-Key / Cookie 等<br/>兼容 HTTP 头与 JSON 引号键值"]
    S3 --> S4["4. redact_bearer<br/>Bearer / Basic / Token 凭据<br/>looks_like_auth_credential 熵校验"]
    S4 --> S5["5. redact_assignments<br/>15 类 SENSITIVE_KEYS 赋值/YAML/--flag<br/>过滤 benign_value · $VAR · 28 个 PROSE_STATUS_WORDS"]
    S5 --> S6["6. redact_prefixed<br/>25 种 TOKEN_PREFIXES 及最小长度<br/>sk-ant- / ghp_ / AKIA / AIza / xoxb- / hf_ 等"]
    S6 --> S7["7. redact_jwt<br/>eyJ 开头的 3 段 Base64URL JWT"]
    S7 --> Out["(redacted_text, replacement_count)"]

    Out --> C1["AI 外发请求 (ai/backend)"]
    Out --> C2["MCP 工具返回 (mcp/host)"]
    Out --> C3["审计日志 (tools/audit.rs)"]
    Out --> C4["屏幕/录制脱敏 (SecretMasker)"]
```

**关键设计考量**：
- **为什么按此顺序串行执行**：更结构化、范围更大的凭据（多行 PEM 私钥、URL userinfo、整行 HTTP Header）先脱敏，后续阶段遇到 `[REDACTED` 前缀自动跳过，防止二次误伤或残片泄漏。
- **避免误伤正常日志与代码**：`redact_assignments` 中，`$API_KEY` / `${SECRET}`（仅全大写环境变量占位符，而 `$2b$12$...` bcrypt 哈希仍会脱敏）、`<placeholder>`、`{{template}}`、`true`/`false`/`null` 均由 `benign_value` 豁免；对于无引号的冒号形态（如报错日志 `invalid token: expired`），对照 28 个 `PROSE_STATUS_WORDS`（`expired`/`invalid`/`missing`/`revoked` 等）豁免，避免把报错信息误删导致 AI 无法诊断。
- **UTF-8 安全**：早期版本曾混用字符与字节索引导致 CJK 文本 panic；现全部基于 `&str` 合法字节边界切片，已通过 `masker_delegates_to_redact_and_survives_cjk` 单测锁死。

---

### 2.9 `bg_cmd.rs` 与异步后台轮询面板体系

Rift 内置的 11 个在 [src/app/lifecycle.rs](../../src/app/lifecycle.rs) `poll_async_panels` 中统一接入事件循环的工具面板（`git_panel`、`cicd`、`docker`、`port_dashboard`、`process_tree`、`network_monitor`、`system_info`、`file_manager`、`history`、`heatmap`、`hud`）以及独立的 `ssh_tunnel` 视图，全部构建在 [src/tools/bg_cmd.rs](../../src/tools/bg_cmd.rs) 之上。

```mermaid
sequenceDiagram
    participant UI as UI 主线程 (about_to_wait)
    participant Panel as 工具面板 (GitPanel / Hud)
    participant Task as BgTask (gen u64)
    participant Worker as 命名工作线程 (bg_cmd)
    participant Child as 子进程组 (pgid == pid)

    UI->>Panel: 打开 / 切换 CWD / 按 r 刷新
    Panel->>Task: spawn(name, wake=true, work)
    Note over Task: 1. 旧任务 prev_cancel.store(true)<br/>2. gen += 1, loading = true
    Task->>Worker: spawn 命名线程 + WakeOnDrop 守卫
    Worker->>Child: run_spec_cancel(): process_group(0)<br/>stdin=null · stdout/stderr 双管独立排空线程

    loop 每 5ms try_wait()
        Worker->>Worker: 检查 cancel 标志与 timeout (3s-10s)
        alt 超时或被取消
            Worker->>Child: kill_group(): SIGHUP -> 200ms -> SIGKILL
            Worker->>Worker: join_bounded(drain_threads, 1s)
        end
    end

    Child-->>Worker: 退出状态 + stdout(<=2MiB) + stderr(<=64KiB)
    Worker->>Task: 未取消则 tx.send((gen, result))
    Note over Worker: tx 先 drop，随后 WakeOnDrop.drop()<br/>调用 crate::wake::wake() 唤醒事件循环

    UI->>Panel: poll_async_panels(): 仅轮询 visible 面板
    Panel->>Task: poll(): try_recv() 丢弃 gen != self.gen 的过期结果
    Task-->>Panel: Some(result) -> 更新数据, loading = false
    alt 仍有任意面板 is_loading()
        UI->>UI: slow_anim = true -> 按 SPINNER_ANIM_INTERVAL (100ms) 重绘
    else 全部空闲
        UI->>UI: 零额外重绘，回归事件驱动休眠
    end
```

**底层稳健性设计**：
1. **进程组全树清理**：所有子进程在 Unix 上以 `CommandExt::process_group(0)` 启动（`pgid == pid`）。超时或面板关闭调用 `cancel()` 时，通过 `crate::platform::spawn::kill_group` 向整个进程组发 `SIGHUP` → 等待 `KILL_GRACE = 200ms` → 发 `SIGKILL` 并回收，避免 `git` hook 或子 shell 变成孤儿进程持续消耗 CPU。
2. **防管道死锁与 OOM**：`stdout`（上限 `DEFAULT_MAX_OUTPUT = 2 MiB`）与 `stderr`（上限 `MAX_STDERR_BYTES = 64 KiB`）各由独立 `rift-bg-drain` 线程并发排空，超出字节继续读取并丢弃（`truncated = true`），既防止子进程写满内核 64 KiB 管道缓冲区死锁，又防止输出洪水撑爆内存。排空线程通过 `join_bounded`（1s/2s 上限）回收，避免被继承 fd 的孙进程拖住。
3. **Panic 安全的唤醒次序**：`BgTask::spawn` 刻意在 `tx` 之前声明 `_wake_guard: WakeOnDrop`。按照 Rust 栈变量逆序析构规则，即使 `work` panic，`tx` 也先 drop（关闭 channel），紧接着 `_wake_guard` 触发 `wake()`，确保 UI 线程唤醒后立即收到 `Disconnected` 并将 `loading` 复位，spinner 绝不永久旋转。
4. **可见性门控与代际去重**：`poll_async_panels` 只在面板 `visible` 时轮询（`hud` 额外在 `hud_visible && hud.needs_update()` 时按 2 秒间隔触发）；切换窗格 CWD 或快速连按 `r` 时，`gen` 递增自动丢弃迟到的旧结果；面板关闭（`overlays::close_all_modals`）立即调用 `.cancel()` 取消在途任务。各面板按自身外部命令耗时设定差异化超时：`hud` 3s、`git_panel`/`process_tree`/`system_info` 5s、`docker_panel`/`port_dashboard`/`network_monitor`/`ssh_tunnel` 8s、`cicd` 10s。

---

### 2.10 其他关键工具机制

- **审计日志**（[audit.rs](../../src/tools/audit.rs)）：写入 `~/.config/rift/audit.log`（`0o600`），默认 `redact_secrets: true` 经 `secret_mask::redact` 脱敏。`log_output` 先 `strip_ansi_escapes` 剥离 CSI/OSC 序列，每次 PTY 输出块最多记录 8 条非空行避免日志膨胀；体积超过 `DEFAULT_MAX_BYTES = 10 MiB` 时原子重命名为 `audit.log.1` 并重开新文件。
- **桌面通知**（[notify.rs](../../src/tools/notify.rs)）：`Notifier::should_notify` 仅当 `threshold_secs > 0`、命令耗时达标且 `!user_sees_pane`（窗口失焦或窗格不可见）时才发送，避免打扰正在盯屏的用户。macOS 调用 `osascript` 前经 `escape_applescript` 清洗换行、C0/DEL 控制字符、反斜杠与双引号（杜绝 AppleScript 语法错误与注入）；Linux 调用 `notify-send`；均经 `spawn_reaped` 在分离线程回收子进程，防止每条通知泄漏一个僵尸进程。
- **URL 识别与安全打开**（[url_detect.rs](../../src/tools/url_detect.rs)）：`detect_urls` 支持括号/方括号计数配对（完美保留 Wikipedia `Rust_(programming_language)`、IPv6 `[::1]:8080`、查询参数 `q[]=1`，同时剥离外围包裹的 `(url)` 与句末 `.,;:!?`），并识别 CJK 全角标点为停用符但保留路径内的中文字符。`open_url` 强制通过 `is_safe_open_url` 仅放行 `http://`/`https://` 且禁止控制符、空白及 `-` 开头主机名，macOS 上配合 `open -- <url>` 防参数注入，彻底阻断 `file://`、`javascript:`、`ssh://` 等恶意协议。
- **输入广播**（[sync_input.rs](../../src/tools/sync_input.rs) + [shortcuts.rs](../../src/app/shortcuts.rs)）：`SyncInput` 提供按 `pane_id` 集合管理的抽象，而在 `App` 运行时中，当前通过窗口级 `app.win.broadcast: bool`（快捷键 `Broadcast`，macOS `mod+alt+i` / Linux `ctrl+alt+i`，窗口标题栏显示 `[BROADCAST]`）在输入管线第 7 层与 IME 提交路径中将按键字节广播至活动标签页所有窗格。

---

## 3. 网络子系统：SSH 客户端与内嵌浏览器（`src/network/`）

### 3.1 原生 SSH 客户端（`src/network/ssh/`）

Rift 内置纯 Rust SSH2 客户端（基于 `russh = "0.64"`），无需依赖外部 `ssh` 可执行文件，直接将远程会话伪装成与本地终端完全同构的 `PtyKind::Ssh(SshPty)`（定义于 [src/window/pane.rs](../../src/window/pane.rs)）。上层 `WindowManager`、`Terminal`、`Renderer` 只需统一调用 `try_read()` / `write()` / `resize()`，并在需要本地语义的地方区分对待（例如新建标签页继承 CWD 时对 `PtyKind::Ssh` 返回 `None` 避免把远端路径当本地路径；关闭窗口检查运行中进程时对 `PtyKind::Ssh` 恒返回 `true` 弹出确认）。

```mermaid
sequenceDiagram
    participant UI as "UI 主线程 (App / lifecycle)"
    participant Dlg as "SshDialog / ConfirmModal"
    participant ConnT as "连接等待线程 (do_ssh_connect)"
    participant Tokio as "ssh-session 线程 (单线程 Tokio + russh)"
    participant Srv as "远端 SSH 服务器"

    UI->>Dlg: "用户输入主机或选已保存项"
    Dlg-->>UI: "Some(SshConnectRequest)"
    UI->>ConnT: "spawn 后台线程调用 SshPty::connect()"
    Note over UI: "app.win.ssh_connecting = Some(SshConnecting)"
    ConnT->>Tokio: "spawn ssh-session 线程 (current_thread RT)"
    Tokio->>Srv: "russh::client::connect (30s 净网络预算)"
    Srv-->>Tokio: "呈现服务器公钥 PublicKeyOrCertificate"
    Tokio->>Tokio: "Handler::check_server_key -> known_hosts::check"

    alt "HostKeyStatus::Unknown"
        Tokio->>UI: "prompts.send(HostKeyPrompt) + awaiting=true + proxy.send_event(())"
        Note over ConnT,Tokio: "awaiting==true 期间暂停扣除 30s 连接超时，独立享受 180s PROMPT_TIMEOUT"
        UI->>Dlg: "about_to_wait 收到 prompt -> show_ssh_host_key (默认选中 Cancel)"
        Dlg-->>Tokio: "oneshot reply.send(true / false)"
        alt "用户点击 Trust & connect"
            Tokio->>Tokio: "known_hosts::learn() 写入 ~/.ssh/known_hosts"
        else "Cancel 或超时"
            Tokio-->>ConnT: "refusal 记录原因 -> 返回 SshError::Connection"
        end
    else "HostKeyStatus::Mismatch (MITM) 或 Unreadable"
        Tokio-->>ConnT: "拒绝连接并记录告警文案"
    end

    Tokio->>Srv: "authenticate(): Agent -> ~/.ssh/id_{ed25519,ecdsa,rsa} / KeyFile / Password"
    Tokio->>Srv: "channel_open_session -> request_pty(xterm-256color) -> request_shell"
    Tokio-->>ConnT: "ready_tx.send(Ok(()))"
    ConnT-->>UI: "tx.send(Ok(SshPty)) + proxy.send_event(())"
    UI->>UI: "Pane::from_ssh -> add_ssh_tab -> save_host"

    par "tokio::select! 并发双循环"
        Tokio->>UI: "read_loop: data_tx.send(bytes).await (有界 64 槽) + proxy.send_event(())"
    and
        UI->>Tokio: "write_loop: cmd_rx (Write / Resize / Close)"
    end
```

**关键架构亮点与防踩坑设计**（[session.rs](../../src/network/ssh/session.rs)）：
1. **单线程 Tokio 内的协作式背压**：`SshPty` 输出通道刻意选用 `tokio::sync::mpsc::channel(64)`（异步有界）而非阻塞 `std::sync::mpsc::sync_channel`。当 UI 线程暂时来不及消费远端刷屏输出时，`read_loop` 在 `data_tx.send().await` 上协作让出，而同处 `tokio::select!` 中的 `write_loop`（发送 Ctrl-C、窗口 `window_change`、`Close`）与 `russh` 心跳（`keepalive_interval = 15s`，`inactivity_timeout = 120s`）仍能即时执行，绝不死锁（单测 `async_data_backpressure_does_not_block_write_loop_in_single_thread_rt` 直接验证）。
2. **双计时器超时解耦**：`SshPty::connect` 与 `ssh_run` 共享 `awaiting: Arc<AtomicBool>`。网络建连限时 30s（每 250ms 轮询一次），但在等待用户核对主机指纹弹窗时暂停扣减 30s 预算，改由 `PROMPT_TIMEOUT = 180s` 管控；断开连接时 `handle.disconnect` 限时 5s，避免死套接字把线程拖满 120s 不活跃超时。
3. **认证链路、RSA 哈希协商与密码内存零化**：`AuthMethod` 支持 `Password`（实现 `SshConfig::redact_secrets` 与 `Drop` 逐字节 `write_volatile` 零化内存密码并禁止 `Debug` 明文打印）、`KeyFile(PathBuf)` 与 `Agent`（UI 默认）。`Agent` 在 Unix 上优先通过 `AgentClient::connect_env()` 遍历 `ssh-agent` 密钥，并对 RSA 公钥自动调用 `best_supported_rsa_hash()` 协商 `rsa-sha2-512`/`256`；若 agent 不可用或无匹配密钥，仅在 `HOME` 非空有效时回退尝试 `~/.ssh/id_ed25519`、`id_ecdsa`、`id_rsa`（`HOME` 未设时绝不回退相对路径 `.ssh/...`）。
4. **主机配置持久化**（[dialog.rs](../../src/network/ssh/dialog.rs)）：`SshDialog` 在 `Mode::List`（已保存主机列表 + `+ New Connection`）与 `Mode::Input`（Alias/Host/User/Port 表单）间切换，保存至 `~/.config/rift/ssh_hosts.json`（通过 `config::write_atomic_mode(..., 0o600)` 软链安全原子写盘，向后兼容旧版 `label` 字段）。

#### 自研 OpenSSH `known_hosts` 主机密钥验证状态机

为了避免第三方库在权限拒绝时静默返回空集（误降级为 `Unknown` 诱骗首次信任）以及在遇到 Tab 分隔符、通配符或一行旧版 `ssh-dss` 密钥时中断后续有效行解析，[src/network/ssh/known_hosts.rs](../../src/network/ssh/known_hosts.rs) 直接实现了符合 OpenSSH 规范的流式解析器与纯判定函数 `classify(recorded, presented)`：

```mermaid
stateDiagram-v2
    [*] --> CheckHome : Handler.check_server_key
    CheckHome --> Unreadable : HOME 未设置或为空 (绝不回退相对 .ssh/known_hosts)
    CheckHome --> ParseFile : 定位 ~/.ssh/known_hosts
    ParseFile --> Unreadable : 权限拒绝 / EISDIR / I/O 错误 (仅 NotFound 视为空库, 其余全部 Fail-Closed!)
    ParseFile --> Classify : 流式解析 OpenSSH 记录:<br/>支持空格与Tab分隔 · 大小写/尾点归一化 · */? 通配与 ! 取反<br/>内置 |1|salt|hash HMAC-SHA1 · 跳过 @cert-authority 与损坏旧密钥行<br/>命中 @revoked 全局吊销密钥直接返回 Mismatch!

    Classify --> Known : 任意一条同算法公钥完全匹配 (支持多密钥/轮换)
    Classify --> Mismatch : 命中 @revoked 或存在同算法公钥但全部不匹配
    Classify --> Unknown : 无同算法公钥 (记录 other_keys 标志)

    Known --> Connected : 返回 Ok(true)
    Unreadable --> Refused : 返回 Ok(false) + 错误原因
    Mismatch --> Refused : MITM / 吊销告警 / 强制拒绝连接 / 弹出 Notice

    Unknown --> PromptUser : 发送 HostKeyPrompt (SHA256 指纹) / 暂停 30s 计时
    PromptUser --> LearnKey : 用户显式选 Trust & connect
    PromptUser --> Refused : 用户选 Cancel (默认选项) / Esc / 180s 超时
    LearnKey --> Connected : 0700 目录 + 0600 原子写入 known_hosts 成功后返回 Ok(true)<br/>(写盘失败则强制中止连接, 绝不放行未持久化信任的会话!)
```

三个核心安全不变量：
- **绝不回退相对路径 & I/O 失败即关闭（Fail-Closed）**：`HOME` 未设置时返回 `Unreadable`；打开或读取 `known_hosts` 时仅 `ErrorKind::NotFound` 进入首次连接 `Unknown`，`PermissionDenied`、`IsADirectory` 或中途读错一律返回 `Unreadable` 拒绝建连。
- **`@revoked` 全局吊销与 `@cert-authority` 隔离**：即使前面某行已匹配为 `Known`，只要文件任意位置存在 `@revoked` 匹配当前呈现公钥，立即判定为 `Mismatch` 阻断；`@cert-authority` CA 条目绝不被误当作普通主机叶密钥比对。
- **`learn()` 原子持久化与硬门禁**：用户点击信任后，`learn` 自动创建 `0700` `~/.ssh` 目录、修补原文件缺失的尾换行并通过 `0600` 原子替换落盘；若落盘失败，建连立即报错中止。

---

### 3.2 内嵌浏览器与 WebView 停靠布局（`src/network/browser/` + `webview.rs`）

内嵌浏览器由编译特性 `--features webview`（`wry = "0.57"`，开启 `devtools`）驱动，采用**混合渲染架构**：网页正文由 OS 原生子视图 `wry::WebView`（`WebViewPane`）承载，而分隔条、工具栏、图标按钮（Bresenham 粗线绘制）、CJK 单元格宽度对齐的地址栏与 1.1 秒周期加载进度条全部由 Rift 在 CPU/GPU 帧缓冲中自绘（[chrome.rs](../../src/network/browser/chrome.rs)），从而完美适配主题配色且无需额外 GUI 框架。

```mermaid
flowchart LR
    subgraph Window["OS 窗口 (物理像素 W × H，顶部扣除 tab_bar_h)"]
        direction LR
        Term["Terminal Panes<br/>宽度 = split_x<br/>(最大化时 = 0)"]
        Gutter["Gutter 分隔拖动手柄<br/>宽度 = max(3, round(4*scale))<br/>含左侧 3px 扩展抓取区"]
        subgraph Browser["Browser 区域 (avail_w * ratio, ratio ∈ [0.2, 0.8])"]
            direction TB
            Toolbar["自绘工具栏 (height = cell_h + 12)<br/>[Back] [Fwd] [Reload/Stop] [AddrField] [Max] [Close]<br/>底部 2*scale 像素加载进度条"]
            Web["原生 wry::WebView 子视图<br/>web_logical() = 物理坐标 / scale"]
        end
        Chat["AI Chat 停靠侧栏<br/>chat.dock_w(W)<br/>优先占据最右侧"]
    end

    Term --- Gutter --- Browser --- Chat
    Web -. "FOCUS_SCRIPT (仅 e.isTrusted)<br/>window.ipc.postMessage('focus')" .-> Poll["browser::poll()<br/>poll_events_filtered(editing)"]
    Poll -. "editing == true 时忽略 Focused<br/>防恶意页面劫持地址栏焦点" .-> Focus["BrowserUi.focused 仲裁"]
```

**核心协作机制**：
1. **三栏停靠单一事实来源**：[browser/mod.rs](../../src/network/browser/mod.rs) 中 `App::browser_geometry_for(w, h)` 先从窗口总宽 `w` 扣除右侧 `chat.dock_w(w)`，再把剩余宽度交给 `BrowserLayout::compute` 切分出 `terminal | gutter | browser`（默认 `DEFAULT_RATIO = 0.5`，拖动限制在 `MIN_RATIO = 0.2` 到 `MAX_RATIO = 0.8` 之间；最大化时 `terminal_w = 0` 且无分隔条）。由于 `wry` 接收 DPI 无关的逻辑坐标，而 Rift 以物理像素绘制，`web_logical()` 统一除以 `scale_factor` 后调用 `wv.set_bounds()`，避免 Retina 屏错位。
2. **原生视图与 winit 的焦点争夺治理**：`wry::WebView` 作为 OS 原生子视图成为 First Responder 时，winit 收不到页面内的键鼠事件。Rift 通过三管齐下解决：
   - **页面点击感知**：每个页面注入 `FOCUS_SCRIPT`，监听捕获阶段 `mousedown`/`keydown`，校验 `e.isTrusted`（防网页 JS 伪造事件）后经 `window.ipc.postMessage('focus')` 通知宿主将 `browser.focused = true`；
   - **防地址栏焦点劫持**：用户按 `Cmd+L` 编辑地址栏时，`begin_edit` 调用 `wv.focus_parent()` + `window.focus_window()` 把键盘交还 winit，同时 `about_to_wait` 中的 `browser::poll` 调用 `poll_events_filtered(editing)` 在编辑期间忽略 `WvEvent::Focused` IPC，避免加载中网页脚本抢走光标；
   - **菜单加速器穿透**：原生菜单快捷键（`BrowserCmd`: `Back`/`Forward`/`Reload`/`FocusAddress`/`Close`）在 WebView 持有键盘焦点时依然有效，但非 `FocusAddress` 命令仅在 `focused || editing` 时生效，避免拦截终端自身快捷键。
3. **全链路协议白名单与健壮性**：
   - `smart_url`、`WebViewPane::new`、`navigate`、`with_navigation_handler` 以及 `window.open` / `target=_blank` 回调**全链路强制执行 `is_safe_webview_url` 白名单**（仅允许 `http://`、`https://` 与 `about:blank`，无控制字符、非 `https:///path`），彻底阻断页面重定向或地址栏输入触发 `file://`、`javascript:`、`data:` 及自定义 OS URI scheme；
   - 隐藏浏览器时若 DevTools 打开则先 `close_devtools()`，防止残留孤儿检查器窗口；
   - `LOAD_TIMEOUT = 10s` 兜底清除永不触发 `LoadFinished` 的失败导航进度条；每轮 `poll_events_filtered` 主动拉取 `webview.url()` 以同步 SPA `history.pushState` 变更。
4. **智能地址栏与 CJK 对齐纯文本模型**：[smart_url.rs](../../src/network/browser/smart_url.rs) 将无 scheme 输入分为三类：`localhost` / `*.localhost` / IPv4 / `[IPv6]` → `http://`，合法域名（非纯数字 TLD）→ `https://`，含空白、不安全协议或普通词 → Google 搜索（百分号编码）。[field.rs](../../src/network/browser/field.rs) 实现支持 CJK 双宽单元格光标定位与水平滚动的纯 `Vec<char>` 单行编辑器，[webview_dialog.rs](../../src/network/webview_dialog.rs) 则在尚未创建 WebView 时提供初次打开 URL 的弹窗。

---

## 4. WASM 插件系统与沙盒（`src/plugin/`）

Rift 通过可选编译特性 `--features plugins` 集成 `wasmtime = "49"`，代码位于 [src/plugin/mod.rs](../../src/plugin/mod.rs) 与 [src/plugin/host.rs](../../src/plugin/host.rs)，并附带示例工程 [examples/hello_plugin/](../../examples/hello_plugin/src/lib.rs)。

### 4.1 宿主对象模型与能力边界

```mermaid
classDiagram
    class PluginManager {
        -engine: Result_Engine_String
        -plugins: Vec_LoadedPlugin
        +new() PluginManager
        +try_new() Result_PluginManager_PluginError
        +load(path: PathBuf) Result_Unit_PluginError
        +list() Vec_PluginMetaRef
        +plugin_count() usize
        +update_term_state(cols, rows, row, col)
        +on_output(data: bytes) Vec_Vec_u8
        +on_key(data: bytes) Vec_Vec_u8
    }
    class LoadedPlugin {
        -meta: PluginMeta
        -store: Store_PluginState
        -instance: Instance
    }
    class PluginMeta {
        +name: String
        +version: String
    }
    class PluginState {
        +output_buffer: Vec_u8
        +log_buffer: Vec_String
        +term_cols: i32
        +term_rows: i32
        +cursor_row: i32
        +cursor_col: i32
        +limits: StoreLimits
    }
    class HostFunctions {
        <<namespace rift>>
        +term_cols() i32
        +term_rows() i32
        +term_cursor_row() i32
        +term_cursor_col() i32
        +term_write(ptr: i32, len: i32)
        +term_log(ptr: i32, len: i32)
    }

    PluginManager "1" *-- "*" LoadedPlugin
    LoadedPlugin "1" *-- "1" PluginMeta
    LoadedPlugin "1" *-- "1" PluginState : "Store 持有"
    LoadedPlugin ..> HostFunctions : "Linker 注入"
```

### 4.2 插件加载、钩子调用与沙盒防御时序

```mermaid
sequenceDiagram
    participant Host as "PluginManager (Host)"
    participant Store as "wasmtime::Store<PluginState>"
    participant Guest as "WASM Guest 模块"
    participant API as "host.rs (rift::*)"

    Note over Host: "load(path): Engine 开启 consume_fuel(true)"
    Host->>Store: "Store::new + limiter(StoreLimits: 16MiB 内存 / 10k 表项 / 2 内存)"
    Host->>Store: "set_fuel(10_000_000) + host::register(&mut linker)"
    Host->>Guest: "linker.instantiate()"
    opt "导出 init() -> i32"
        Host->>Store: "重置 fuel = 10_000_000"
        Host->>Guest: "init()"
        Guest->>API: "term_cols() / term_log(ptr, len)"
        Guest-->>Host: "rc == 0 (非 0 返回 InitFailed)"
        Note over Host: "刷新 log_buffer，并清空 init() 期间的 output_buffer<br/>防止初始化写 PTY 泄漏到后续钩子"
    end
    Host->>Guest: "plugin_name() / plugin_version() -> read_cstr_bounded(1024B)"

    Note over Host: "运行时事件: on_output(data) / on_key(data)"
    Host->>Store: "set_fuel(10_000_000) & 清空残留 output_buffer/log_buffer"
    Host->>Guest: "malloc(len) -> ptr"
    Host->>Host: "checked_guest_range(ptr, len, mem.len()) 校验后拷贝 data"
    Host->>Store: "set_fuel(10_000_000)"
    Host->>Guest: "on_output(ptr, len) / on_key(ptr, len)"
    Guest->>API: "term_write(p, l) / term_log(p, l)"
    API->>API: "checked_guest_range + clamp_guest_range<br/>写 output_buffer(<=64KiB) / log_buffer(<=256条 × 4KiB)"
    Host->>Store: "set_fuel(10_000_000)"
    Host->>Guest: "free(ptr, len)"
    Host->>Host: "刷新日志并 drain output_buffer 返回给调用方写入 PTY"
```

**沙盒纵深防御常量清单**：
- **防死循环冻住 UI**：`Engine` 开启 `consume_fuel(true)`，每次调用 `instantiate`、`init`、`malloc`、钩子、`free`、元数据导出前均重置 `DEFAULT_CALL_FUEL = 10_000_000` 条指令预算，耗尽立即 trap 而不阻塞宿主；每次调用入口预先清空 `output_buffer`/`log_buffer`，杜绝上一次 trap 残留的输出在下一轮钩子中被误发送到 PTY。
- **防内存炸弹**：`StoreLimitsBuilder` 限制单插件线性内存上限 `MAX_PLUGIN_MEMORY_BYTES = 16 MiB`、`table_elements = 10_000`、`instances = 4`、`memories = 2`、`tables = 4`。
- **防宿主机分配攻击与越界 Panic**：`checked_guest_range(ptr, len, mem_len)` 使用 `usize::try_from` + `checked_add` 拒绝负指针、负长度、整型溢出与越界；`clamp_guest_range` **在从线性内存拷贝到宿主 Vec 之前**先按剩余额度截断，避免恶意插件传入超大 `len` 触发宿主机巨额内存分配。单次钩子 `output_buffer` 硬限 `MAX_OUTPUT_BYTES = 64 KiB`、`log_buffer` 硬限 `MAX_LOG_MESSAGES = 256` 条且单条 `MAX_LOG_MSG_BYTES = 4 KiB`（在合法 UTF-8 字符边界截断），元数据 C 字符串硬限 `MAX_PLUGIN_STR_BYTES = 1024`。
- **无 WASI / 无系统调用**：`Linker` 仅注册 6 个 `rift::*` 纯内存/状态函数，不挂载 WASI，插件天然无文件系统、网络、环境变量或进程派生权限。

> [!NOTE]
> **当前集成定位与 ABI 对齐**：
> 1. `src/plugin/` 为可选编译特性（`--features plugins`）下的预置可扩展沙盒宿主库，由 CI 全量编译并通过 WAT 端到端实例化、钩子调用、燃料耗尽与越界防御单测（当前尚未默认绑定到 GUI 事件循环的自动加载目录）。
> 2. [examples/hello_plugin/src/lib.rs](../../examples/hello_plugin/src/lib.rs) 已完整对齐 `#[link(wasm_import_module = "rift")]` ABI 命名空间、FFI `unsafe extern "C"` 裸指针契约以及 `malloc(size <= 0)` 零字节防 UB 保护，并在 CI 中编译 `wasm32-unknown-unknown` 目标做持续验证。

---

## 5. 对抗性审查测试套件（`src/audit/`）

[src/audit/mod.rs](../../src/audit/mod.rs) 仅在 `#[cfg(test)]` 下编译，不改变任何生产代码，也不增加发布包体积。它并非普通单元测试，而是面向真实用户环境、恶意字节流与极端性能场景的**对抗性审查框架（Adversarial-Review Harness）**，用来持续回归验证历史批评项（Critic Hypotheses `H1` / `H4` / `H5` / `H7` / `H8` / `H9` / `H10`）。

```mermaid
flowchart TD
    subgraph Harness["公共审查基座 (src/audit/mod.rs)"]
        Soft["Soft 软断言收集器<br/>输出 AUDIT|area|id|PASS/FAIL/INFO|msg<br/>finish() 统一汇总失败项"]
        Locks["环境隔离原语<br/>RSS_LOCK (串行化 RSS 内存差值检测)<br/>sandbox_home() (要求 $HOME 含 rift-audit)<br/>write_png() (零依赖离屏渲染存证)"]
    end

    Harness --> Core["终端核心与渲染 (Items 1-3)"]
    Core --> M1["shell_real.rs (473L)<br/>真实 zsh/bash PTY + OSC 133/7"]
    Core --> M2["render.rs (208L · H7/H8/H9)<br/>离屏 PNG · 宽字/SGR/窄宽重排"]
    Core --> M3["perf.rs (252L · H1)<br/>吞吐/帧时/回滚内存/yes 洪峰背压"]

    Harness --> Layout["布局、块与文本 (Items 4-6)"]
    Layout --> M4["splits.rs (324L)<br/>30 窗格 · 20000 步随机 Fuzz · 会话往返"]
    Layout --> M5["blocks.rs (159L)<br/>块折叠/导航/拷贝/回滚裁剪一致性"]
    Layout --> M6["textops.rs (153L)<br/>URL 表 · 词选 · Unicode 搜索与选区"]

    Harness --> Security["网络、安全与畸形输入 (Items 7-11)"]
    Security --> M7["ai_net.rs (287L · H10)<br/>mock_llm.py SSE/超时/取消/超长行"]
    Security --> M8["safety.rs (188L)<br/>ExecPreview 绕过对抗 + 4s 防挂死"]
    Security --> M9["escapes.rs (296L · H4)<br/>CSI/OSC/DCS/APC 炸弹 · 查询放大 · 图片炸弹"]
    Security --> M10["robust.rs (184L)<br/>极端缩放 · 窗格高频开关 · 僵尸/FD/线程泄漏"]
    Security --> M11["cfg.rs (128L · H5)<br/>畸形 config.toml · 未知主题 · 配置保存往返"]
```

### 11 个对抗性审查模块逐项验证矩阵

| 序号 | 模块文件 | 行数 | 关联批评项 | 核心验证场景与不变量 |
|---:|---|---:|---|---|
| 1 | [shell_real.rs](../../src/audit/shell_real.rs) | 473 | Item 1 | 通过 `build_shell_command()` 启动真实 `zsh`（含真实/精简 `.zshrc`、共存 iTerm2 集成）与 `bash`（含 macOS 系统 bash 3.x）真实 PTY，验证 OSC 133/7 标记注入与命令提取（使用 `ENV_LOCK` 串行保护环境变量） |
| 2 | [render.rs](../../src/audit/render.rs) | 208 | Item 2 · H7/H8/H9 | 将真实命令输出、类 Vim 备选屏、Unicode 宽字、SGR 样式、粗体/斜体/下划线像素差异（H9）以及“先压窄再拉宽”重排（H7）离屏渲染并经自研 `write_png` 输出 PNG 核验 |
| 3 | [perf.rs](../../src/audit/perf.rs) | 252 | Item 3 · H1 | 标定解析吞吐量、帧渲染时间、海量回滚区 RSS 占用，以及 `yes` 洪峰下有界输出通道背压是否防内存失控（H1） |
| 4 | [splits.rs](../../src/audit/splits.rs) | 324 | Item 4 | 最小尺寸守卫下拆分 30 个窗格、无守卫深层嵌套 30 层、焦点/交换/缩放/均分/关闭；**20,000 次随机分屏操作 Fuzz** 校验零重叠与不越界；多窗格 `session` 保存恢复往返 |
| 5 | [blocks.rs](../../src/audit/blocks.rs) | 159 | Item 5 | 命令块折叠视图与导航偏移、软换行与边界行输出拷贝、回滚缓冲区裁剪时块索引与行号偏移一致性、海量块 `MAX_BLOCKS` 上限与性能 |
| 6 | [textops.rs](../../src/audit/textops.rs) | 153 | Item 6 | 20+ 边界用例表测试 URL 提取（Wikipedia 括号、CJK 句号、JSON 嵌套、IPv6、Markdown）、路径/URL 选词范围、Unicode 搜索不 panic 及宽字/折行选区复制 |
| 7 | [ai_net.rs](../../src/audit/ai_net.rs) | 287 | Item 7 · H10 | 拉起本地 `tests/mock_llm.py` 模拟 OpenAI SSE 与 Ollama NDJSON 流：校验超时、卡死与主动取消、超长无换行响应行内存边界（受 `RSS_LOCK` 保护）、非流式 JSON 解析、`env` 密钥激活逻辑（H10） |
| 8 | [safety.rs](../../src/audit/safety.rs) | 188 | Item 8 | 对 `ExecPreview` 发起对抗性绕过测试（`rm -rf /`、`find -exec rm`、`sudo`、引号/转义、管道执行等）与良性命令防误报；所有用例置于 4s 线程看门狗内防分析挂死；在真实 Shell 提示符下端到端验证命令抽取 |
| 9 | [escapes.rs](../../src/audit/escapes.rs) | 296 | Item 9 · H4 | 向 `Pane::scripted` 注入极端 CSI/光标坐标、超大 OSC/DCS/APC 载荷、非法 UTF-8 随机字节汤、DA/DSR 查询响应放大攻击与 OSC 52 剪贴板边界（H4）、Kitty/Sixel 图片协议内存炸弹；监控耗时、panic 与 RSS 增量 |
| 10 | [robust.rs](../../src/audit/robust.rs) | 184 | Item 10 | 终端极端尺寸缩放（含 0/极小区域）、输出进行中高频开关标签页、关闭窗格后检测是否泄漏孤儿 Shell 与僵尸进程、多轮开关循环核验文件描述符（FD）与线程数零增长 |
| 11 | [cfg.rs](../../src/audit/cfg.rs) | 128 | Item 11 · H5 | 仅在 `sandbox_home`（`$HOME` 含 `rift-audit`）下执行，绝不碰用户真实 `~/.config`；投喂语法损坏/恶意 `config.toml`、缺失字体与未知主题，验证降级不崩溃及 `config_to_toml` 保存往返无信息丢失（H5） |

**Harness 设计亮点**：`Soft` 允许单次测试跑完全部子检查项并以统一格式 `AUDIT|<area>|<id>|PASS|FAIL|INFO|<msg>` 输出便于 CI/脚本抓取，最后由 `finish()` 集中断言；`RSS_LOCK` 避免并行单测互相污染进程级 RSS 差值；`sandbox_home()` 防止开发者误跑 `cargo test` 破坏自己的配置目录。

---

## 6. 关键不变量与易错点

1. **UI 主线程零阻塞原则**：任何涉及文件系统遍历、外部 CLI（`git`/`docker`/`lsof`/`ps`/`gh`/`osascript`）或网络 I/O 的工具，绝不可在 `about_to_wait` 或按键回调中同步执行。必须走 `BgTask<T>` + `run_spec_cancel`（带独立进程组与 `timeout`），或在 `exec_preview` 这种同步交互门禁中受限于 `120ms` 后台线程预算。
2. **后台任务关闭必取消**：凡使用 `BgTask` 的面板，在 `Esc` 关闭或 `overlays::close_all_modals` 时必须调用 `.cancel()`；否则旧线程可能持续跑满超时或在重新打开前触发无意义唤醒。
3. **单线程 Tokio 通道选型陷阱**：`SshPty` 线程使用 `tokio::runtime::Builder::new_current_thread()`，其内部 `read_loop` 向 UI 发送数据必须使用异步有界 `tokio::sync::mpsc::channel`，**严禁**换成同步阻塞 `std::sync::mpsc::sync_channel`，否则背压时会把同线程的 `write_loop`（导致无法发 Ctrl-C 或 Close）与心跳一起冻死。
4. **`known_hosts` 绝不回退相对路径 & 默认选 Cancel**：`HOME` 缺失必须返回 `Unreadable` 拒绝建连；未知主机密钥弹窗 `default_sel` 必须指向 `"Cancel"`（索引 1），防止用户惯性敲回车误信 MITM。
5. **WebView 焦点与坐标双陷阱**：`wry::WebView` 使用逻辑像素而 Rift 渲染器使用物理像素，每次 `chat` 侧栏展开/收起、分隔条拖动或窗口缩放都必须经 `browser::relayout` 同步 `web_logical()`；地址栏编辑期间必须使用 `poll_events_filtered(true)` 屏蔽页面 `Focused` IPC，且 `FOCUS_SCRIPT` 必须校验 `e.isTrusted`。
6. **两套模糊匹配器与 Frecency 污染**：不要混淆 `tools::fuzzy::FuzzyMatcher`（贪心）与 `command_palette::fuzzy_match`（DP）；往 Command Palette 新增基于下标的动态条目时，务必为其 ID 加上免记录前缀（类似 `tab-dyn:`）并过滤出 `Recent` 组。
7. **Enter 拦截的两种提交路径**：`exec_preview` 拦截用户手敲的回车时，字符已在 PTY 缓冲区内，`app.win.exec_preview_pending` 必须为 `None`，确认仅发送 `b"\r"`；若是面板发起的命令，必须存入 `exec_preview_pending = Some(cmd)` 并在确认时调用 `write_panel_command_now`，切勿混用导致命令重复或丢失。
8. **WASM 插件导入命名空间与沙盒限额**：宿主注册命名空间为 `"rift"` 而非示例注释中的 `"rterm"`；任何读取 Guest 线性内存的宿主函数，必须先 `checked_guest_range` 再 `clamp_guest_range`，绝对禁止用未截断的 Guest `len` 分配宿主内存。
9. **审计测试不要直接污染真实 `$HOME`**：运行 `audit::cfg` 等写盘测试时必须按文档传入临时沙盒 `HOME=$(mktemp -d -t rift-audit)`；涉及进程 RSS 对比的新增测试必须先获取 `audit::rss_serial()` 锁。

---

## 7. 扩展指南

### 7.1 如何新增一个异步开发者工具面板

以新增一个类似 `GitPanel` / `PortDashboard` 的异步工具面板（如 `KubePanel`）为例，按以下 6 步接入即可保持与全站架构一致：

1. **创建纯状态 + 渲染模块** [src/tools/kube_panel.rs](../../src/tools/mod.rs)：
   - 定义 `KubePanel { pub visible: bool, items: Vec<...>, selected: usize, error: Option<String>, task: BgTask<Result<Vec<...>, String>> }` 与 `KubeKey` 枚举；
   - `refresh(&mut self)` 调用 `self.task.spawn("kube-panel", true, move |cancel| { ... run_spec_cancel(&spec, Some(cancel)) ... })`，外部 CLI 必须配置 `.timeout(...)` 与 `.max_output(...)`；
   - 提供 `poll_async(&mut self) -> bool`（调用 `self.task.poll()` 采纳结果）、`is_loading(&self) -> bool`、`cancel(&mut self)`（关闭时终止进程组）；
   - `render(...)` 使用 `crate::ui::kit::{Ctx, PanelSpec, Tokens}` 统一风格绘制。
2. **注册模块与窗口状态**：
   - 在 [src/tools/mod.rs](../../src/tools/mod.rs) 添加 `pub mod kube_panel;`；
   - 在 [src/app/mod.rs](../../src/app/mod.rs) 的 `WindowState` 中新增 `pub kube_panel: KubePanel` 字段并在初始化器中构造。
3. **接入统一覆盖层栈**（[src/app/overlays.rs](../../src/app/overlays.rs)）：
   - 在 `OverlayId` 枚举的 `FullOverlay` 区块加入 `KubePanel`；
   - 将其加入 `active_modal` 判定、`close_all_modals`（务必调用 `.visible = false; .cancel();`）、鼠标滚轮分发与 `handle_key` 分支（实现 `handle_kube_panel`）；若需要跟随当前窗格目录，在 CWD 同步辅助函数中更新其 `cwd`。
4. **接入异步轮询与动画节流**（[src/app/lifecycle.rs](../../src/app/lifecycle.rs)）：
   - 在 `poll_async_panels` 中添加：
     ```rust
     if app.win.kube_panel.visible {
         if app.win.kube_panel.poll_async() { changed = true; }
         loading |= app.win.kube_panel.is_loading();
     }
     ```
   - 在窗口渲染阶段（覆盖层绘制顺序处）调用 `app.win.kube_panel.render(...)`。
5. **接入入口触发**：在 [src/tools/command_palette.rs](../../src/tools/command_palette.rs) 注册静态 `PaletteItem`（及可选 [src/app/keymap.rs](../../src/app/keymap.rs) 快捷键动作），由 `app/overlays.rs` 切换显示并调用 `refresh()`。
6. **补齐确定性测试**：对输出解析器写纯字符串单测、对极小视口（`0x0`、`10x10`）做渲染不 underflow 测试，并在需要时测试取消/超时路径。

### 7.2 如何编写并编译一个 WASM 插件

参考 [examples/hello_plugin/](../../examples/hello_plugin/Cargo.toml) 与 [src/plugin/host.rs](../../src/plugin/host.rs)：

1. **配置 `Cargo.toml`**：设置 `[lib] crate-type = ["cdylib"]`，无需依赖 `wasm-bindgen` 或 WASI。
2. **显式绑定 `"rift"` 导入命名空间**（避开裸 `extern "C"` 默认导入 `"env"` 的坑）：
   ```rust
   #[link(wasm_import_module = "rift")]
   extern "C" {
       fn term_cols() -> i32;
       fn term_rows() -> i32;
       fn term_cursor_row() -> i32;
       fn term_cursor_col() -> i32;
       fn term_write(ptr: *const u8, len: i32);
       fn term_log(ptr: *const u8, len: i32);
   }
   ```
3. **导出必须与可选 ABI 符号**：
   - **必须导出（用于宿主传递字节切片）**：`#[no_mangle] pub extern "C" fn malloc(size: i32) -> *mut u8` 与 `free(ptr: *mut u8, size: i32)`，以及默认线性内存 `"memory"`；
   - **可选生命周期与元数据**：`init() -> i32`（返回 `0` 表示成功；注意 `init` 中调用 `term_write` 会被宿主丢弃）、`plugin_name() -> *const u8`（NUL 结尾 UTF-8，≤1024B）、`plugin_version() -> *const u8`；
   - **可选事件钩子**：`on_output(ptr: *const u8, len: i32)` 与 `on_key(ptr: *const u8, len: i32)`。单次调用须控制在 `10_000_000` WASM 指令燃料、16 MiB 线性内存、64 KiB `term_write` 与 256 条（每条 ≤4 KiB）`term_log` 预算内。
4. **编译目标产物**：
   ```bash
   rustup target add wasm32-unknown-unknown
   cargo build --target wasm32-unknown-unknown --release
   ```
5. **启用宿主特性**：编译 Rift 时开启 `--features plugins` 激活 `wasmtime` 宿主（`PluginManager::try_new()` + `load(wasm_path)`），后续即可在 `App` 输出与按键管线中接入 `update_term_state` / `on_output` / `on_key`。
