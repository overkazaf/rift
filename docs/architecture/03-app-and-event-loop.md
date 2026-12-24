# 应用层、事件循环与配置升级架构

本文深入剖析 Rift 的应用外壳与基础设施层：从 [main.rs](../../src/main.rs) 的零依赖 CLI 分发与进程初始化开始，穿过 [app/](../../src/app/mod.rs) 的单 UI 线程 `ApplicationHandler` 调度、多窗口 active/parked 交换模型、延迟关闭队列与运行中进程确认、严格 Z-Order 覆盖层栈、7 步键盘输入分层、鼠标与 IME 路由，一直延伸到 [config/](../../src/config/mod.rs) 的手写 TOML Diff-Merge 与 OSC 52 安全边界、[session.rs](../../src/tools/session.rs) 的多窗口会话持久化、[update/](../../src/update/mod.rs) 的 SHA-256 校验自升级以及 [platform/](../../src/platform/mod.rs) 的 macOS 原生集成与无僵尸进程管理。全层遵循**单 UI 线程独占状态 + 后台线程通过 [wake.rs](../../src/wake.rs) 零轮询唤醒 + 纯函数核心可脱离 winit 单测**三条主线。

![Rift 应用层、事件循环与多窗口架构](./rift-event-loop.png)

> 交互版：[rift-event-loop.html](./rift-event-loop.html)（Cocoon-AI 风格，浏览器打开可导出 PNG / PDF）。

---

## 1. 模块地图

下表覆盖本文涉及的全部 26 个源文件（行数来自 `wc -l`，含模块内单元测试）：

| 文件 | 行数 | 核心职责 |
|---|---:|---|
| [src/main.rs](../../src/main.rs) | 266 | 零依赖 CLI 分发、`raise_nofile_limit`、字体回退预热、首窗口构建与 `EventLoop::run_app` |
| [src/wake.rs](../../src/wake.rs) | 24 | 进程全局 `EventLoopProxy<()>` 封装，供后台线程零轮询唤醒 UI 事件循环 |
| [src/app/mod.rs](../../src/app/mod.rs) | 1447 | `App` 与 `WindowState` 定义、`ApplicationHandler` 实现、几何/光标解析与 `WindowEvent` 分发 |
| [src/app/lifecycle.rs](../../src/app/lifecycle.rs) | 1783 | `on_resumed`、`attach_window`、`redraw`（GPU 零上传快路径/CPU 回退）、`about_to_wait` 与 `Sched` 节流 |
| [src/app/windows.rs](../../src/app/windows.rs) | 377 | `WinId`、`pane_id` 命名空间编码、纯 `WindowRegistry<K>` 与 `WindowSlot` 交换原语 |
| [src/app/window_ops.rs](../../src/app/window_ops.rs) | 632 | 多窗口创建/聚焦/遍历、运行中进程统计、`close_queue` 延迟关闭、退出确认与多窗口会话保存 |
| [src/app/overlays.rs](../../src/app/overlays.rs) | 2525 | 严格 Z-Order 覆盖层栈（`OverlayLayer`/`OverlayId`）、键鼠/滚轮拦截、互斥清理与面板命令安全闸门 |
| [src/app/shortcuts.rs](../../src/app/shortcuts.rs) | 980 | 7 步键盘分层路由、`Action`/`ExtendedAction` 执行、菜单栏事件分发、字号缩放与 SSH 异步建连 |
| [src/app/keymap.rs](../../src/app/keymap.rs) | 730 | 内置默认键位表（`ACTIONS` / `EXTENDED_ACTIONS`）、`Chord` 解析、`Guard` 透传策略与 `[keybindings]` 覆盖 |
| [src/app/mouse.rs](../../src/app/mouse.rs) | 1049 | 滚轮/触控板亚行累积、滚动条拖拽、多击/块选与边界自动滚动、右键菜单、粘贴安全净化 |
| [src/app/tabs.rs](../../src/app/tabs.rs) | 770 | 标签栏溢出滚动、拖拽重排与边缘自动滚、双击内联重命名、标签右键菜单与 `TabEvent` 索引重映射 |
| [src/app/ime.rs](../../src/app/ime.rs) | 479 | IME `Preedit`/`Commit` 按覆盖层同构路由、候选窗锚点去重更新、分屏严格裁切的内联组合文本绘制 |
| [src/app/panes.rs](../../src/app/panes.rs) | 370 | 跨平台分屏快捷键、浏览器聚焦上下文接管、分割线双击均分与 DECSET 1004 焦点上报 |
| [src/config/mod.rs](../../src/config/mod.rs) | 938 | `Config` 结构、10 套内置主题与 WCAG 选区对比度算法、`Osc52Policy` 全局原子策略、字体快速校验与原子写 |
| [src/config/toml.rs](../../src/config/toml.rs) | 1390 | 手写 TOML 解析器、值范围钳制、Diff-Merge 就地保存（保留注释与密钥）、`[agents.custom.*]` 解析 |
| [src/tools/session.rs](../../src/tools/session.rs) | 1330 | 多窗口 `session.json` 快照/恢复、手写深度受限 JSON 编解码、防注入 CWD 校验与脱敏回滚 |
| [src/update/mod.rs](../../src/update/mod.rs) | 8 | 自升级子模块导出 |
| [src/update/version.rs](../../src/update/version.rs) | 143 | 最小语义版本（SemVer）解析与排序（含 pre-release 规则） |
| [src/update/release.rs](../../src/update/release.rs) | 374 | GitHub Releases API 拉取、解析、按平台筛选 `.dmg`/`.tar.gz` 与 `.sha256` 资产及限流处理 |
| [src/update/sha256.rs](../../src/update/sha256.rs) | 226 | 纯 Rust 流式 FIPS 180-4 SHA-256 哈希器与 GNU/BSD 校验文件解析 |
| [src/update/install.rs](../../src/update/install.rs) | 801 | HTTPS/文件名校验、流式下载+哈希、macOS `hdiutil`/`ditto`/`renamex_np` 交换、Linux tar.gz 解压与原子替换 |
| [src/update/ui.rs](../../src/update/ui.rs) | 532 | GUI 升级流：请求合并 `FetchState`、代际与看门狗、`.restore-after-upgrade` 标记与确认弹窗联动 |
| [src/update/cli.rs](../../src/update/cli.rs) | 252 | `rift upgrade` 命令行子命令（`--list` / `--check` / `--pre` / `--no-verify` / `--yes`） |
| [src/platform/mod.rs](../../src/platform/mod.rs) | 4 | 平台适配模块导出 |
| [src/platform/macos.rs](../../src/platform/macos.rs) | 88 | macOS `NSWindow` 透明度控制（`alphaValue`/`setOpaque_`）与 Dock 图标未读角标 |
| [src/platform/spawn.rs](../../src/platform/spawn.rs) | 163 | `spawn_reaped` 无僵尸子进程派生与 `kill_group` 进程组 SIGHUP→SIGKILL 清理 |

---

## 2. 进程入口、资源护栏与启动管线

### 2.1 零依赖 CLI 分发与瘦客户端模式

[main.rs](../../src/main.rs) 不依赖 `clap` 或任何参数解析 crate，先通过 `argv[1]` 拦截四类无 GUI 子模式，再遍历常规 flag：

- **瘦客户端子命令**：`rift mcp`（`mcp::bridge::run`，stdio ⇄ Unix socket 桥接）、`rift agent-event <state>`（`agents::cli::run`，外部代理 hook 上报）、`rift upgrade [...]`（[update/cli.rs](../../src/update/cli.rs) 自升级）。这些模式均不初始化字体、渲染器或 `EventLoop`，毫秒级退出。
- **离屏渲染模式**：参数中出现 `--screenshot` 时直接进入 `screenshot::run`，复用 CPU 渲染路径产出产品截图。
- **GUI 预处理 flag**：`--version` / `-V`、`--list-keybindings`（加载配置并打印 `Keymap::table()`）、`--help` / `-h`、`--demo <name|list|FILE.cast>`（调用 `tools::tutorial::set_startup` 预约启动教程）、`--config PATH` / `--config=PATH`（写入 `CONFIG_PATH_OVERRIDE: OnceLock<PathBuf>`）。

### 2.2 文件描述符上限护栏（`raise_nofile_limit`）

在 Unix 平台进入 GUI 启动前，[main.rs](../../src/main.rs) 立刻调用 `raise_nofile_limit()`。其背后的历史教训非常典型：

- 每个 `Pane` 会持有多个文件描述符（PTY master、reader dup、writer dup，加上可能存在的管道与 Unix socket）。
- macOS 默认软上限 `RLIMIT_NOFILE` 仅为 **256**；长时间运行或开启大量分屏后一旦触顶，`openpty` 会直接失败并导致新建标签/分屏 panic。
- 实现上并未盲目把软上限设为 `RLIM_INFINITY`（老版 macOS 内核会返回 `EINVAL`，且某些遗留子进程启动时会遍历 `0..rlim_cur` 关闭全部 fd 造成卡顿），而是设置两级目标：
  1. 首选 `TARGET_NOFILE = 65536`（与系统硬上限 `lim.rlim_max` 取最小值）；
  2. 若 `setrlimit` 失败，降级尝试 macOS `<sys/syslimits.h>` 的 `OPEN_MAX_FALLBACK = 10240`。

### 2.3 GUI 启动时序与首窗口创建

GUI 模式的核心启动过程横跨 `main()` → `App::new_with_session()` → `EventLoop::run_app()` → `ApplicationHandler::resumed()` → `lifecycle::attach_window()`，遵循“**尽早并行预热、首窗口同步就绪、其余会话窗口在事件循环启动后展开**”的策略：

```mermaid
sequenceDiagram
    participant Main as main() (main.rs)
    participant Cfg as config::toml / osc52
    participant BG as 后台预热线程
    participant Sess as tools::session / update::ui
    participant App as App::new_with_session
    participant EvLoop as winit EventLoop
    participant Life as lifecycle::on_resumed / attach_window

    Main->>Main: CLI 参数分发 & raise_nofile_limit (65536 / 10240)
    Main->>Cfg: load_config() & set_osc52_policy(config.osc52)
    Main--)BG: renderer::font::prewarm_fallbacks()
    Main->>Main: build_renderer(&config)
    Main->>EvLoop: EventLoop::new() & create_proxy()
    Main->>Main: wake::init(proxy.clone())
    Main->>Sess: load_startup_session(&config)
    Note over Sess: 检查 restore_session 或 take_restore_marker() (600s 内)
    Sess-->>Main: Option~SessionFile~ → 提取窗口0 initial_cwd
    Main->>Main: WindowManager::for_window(..., win=0, initial_cwd)
    alt config.ai_consent != Consent::Declined
        Main--)BG: ai::local::discovery::start()
    end
    Main->>App: App::new_with_session(config, renderer, wm, session, tab0_cwd)
    Note over App: 构建 Keymap / AppMenuBar / LlmManager / MCP<br/>恢复窗口0标签与分屏，其余窗口暂存 pending_windows
    Main->>EvLoop: event_loop.run_app(&mut app)
    EvLoop->>Life: ApplicationHandler::resumed()
    Life->>Life: 校验 first_geometry 在可用显示器上可见 (MIN_VISIBLE=80)
    Life->>EvLoop: event_loop.create_window(attrs)
    Life->>Life: windows.bind(0, os_id) & menubar.init_for_nsapp()
    Life->>Life: attach_window(): IME / 图标 / macOS透明 / DPI字体 / GPU优先或softbuffer
    loop 遍历 pending_windows
        Life->>Life: window_ops::open_window(OpenSpec::from_session(ws))
    end
    Life->>Life: activate(0) & 按 restore_focus 恢复焦点窗口
```

**设计亮点与权衡**：

1. **避免窗口 0 闪烁与 PTY `cd` 注入**：`main()` 在构造 `WindowManager::for_window` 之前就先读出 `startup_session` 并通过 `initial_window_cwd` 解析出首标签页的合法本地目录，直接以该目录 `spawn` 第一个 shell（传给 `App::new_with_session` 的 `tab0_spawned_in_cwd = initial_cwd.is_some()`），彻底避免先在 `$HOME` 启动再往 PTY 塞 `cd ...` 的竞态与回显污染。
2. **GPU-First 零冗余内存分配**：在 [lifecycle.rs](../../src/app/lifecycle.rs) 的 `attach_window` 中，优先尝试 `init_gpu`（受 `RIFT_RENDERER` 环境变量与 `config.renderer` 控制），**仅当 `app.gpu_pipeline_absent()` 为真时才分配 `softbuffer::Context` 与 `Surface`**，避免 GPU 模式下白白占用额外的 CPU 呈现上下文。
3. **跨线程零轮询唤醒（[wake.rs](../../src/wake.rs)）**：全局 `static PROXY: Mutex<Option<EventLoopProxy<()>>>` 在 `main()` 中一次性注册。PTY reader、SSH、LLM 流式请求、MCP socket、自升级下载线程和异步 dev-tool 面板在产出结果后调用 `wake::wake()`（内部 `send_event(())`），让 UI 主线程在空闲时可以安全地进入长睡眠，无需毫秒级忙轮询。

---

## 3. 核心对象模型与多窗口 Swap-In 架构

### 3.1 `App`（进程全局）与 `WindowState`（单窗口独占）的职责边界

Rift 的多窗口模型采用极具特色的 **Active / Parked Swap-In** 设计（[app/mod.rs](../../src/app/mod.rs)、[app/windows.rs](../../src/app/windows.rs)、[app/window_ops.rs](../../src/app/window_ops.rs)）：

- `App` 持有所有**进程全局**子系统：`config`、`keymap`、`llm`、`menubar`、`secret_mask`、`audit`、`notifier`、`observer`、`mcp`、`review`、`agents`、`agents_rt`、`workflows`。
- 每个 OS 窗口对应一份完整的 `WindowState`：独立的 `WindowManager`、`Renderer`、字体缩放（`base_font_size` vs `active_font_size`）、`scale_factor`、输入状态（`modifiers`、`selection`、`mui`、`mouse_tracker`、`ime_preedit`、`hovered_files`）、全部窗口级工具面板/弹窗/侧栏（`chat`、`webview`、`confirm`、`search`、`command_palette`、`agents_ui`、`blocks_ui` 等）、调度器 `sched`、GPU/CPU 呈现资源（`gpu_pipeline`、`surface`、`context`、`window`）。
- **Drop 顺序不变量**：`WindowState` 结构体末尾明确排列字段顺序：`gpu_pipeline`、`surface` 在前，`context`、`window` 在后。Rust 按字段声明顺序 drop，保证 GPU 管线和 softbuffer surface 一定先于其引用的底层窗口句柄销毁，避免退出或关窗时出现图形驱动悬垂句柄崩溃。

```mermaid
classDiagram
    class App {
        +Config config
        +Keymap keymap
        +LlmManager llm
        +AppMenuBar menubar
        +UiState mcp
        +Review review
        +AgentRegistry agents
        +Runtime agents_rt
        +Workflows workflows
        +WindowState win
        +HashMap parked
        +WindowRegistry windows
        +Vec close_queue
        +Vec pending_windows
        +activate(id)
        +with_window(id, f)
        +each_window(f)
        +activate_focused()
    }

    class WindowState {
        +WinId id
        +WindowManager wm
        +Renderer renderer
        +f32 base_font_size
        +f32 active_font_size
        +f64 scale_factor
        +ConfirmModal confirm
        +ExecPreview exec_preview
        +Selection selection
        +MouseUi mui
        +MouseTracker mouse_tracker
        +String ime_preedit
        +AgentsUi agents_ui
        +Sched sched
        +Option gpu_pipeline
        +Option surface
        +Option window
    }

    class WindowRegistry {
        -Vec order
        -HashMap os
        -HashMap by_os
        -Vec mru
        -Option focused
        -WinId next
        +reserve() WinId
        +bind(id, os)
        +focus(id) bool
        +remove(id) Option
        +id_of(os) Option
    }

    class WindowSlot {
        <<interface>>
        +id() WinId
        +take_shared_from(prev)
    }

    class Sched {
        -Option last_redraw
        -Option last_anim
        -bool redraw_pending
        +Option last_blink_phase
    }

    class MouseUi {
        +ScrollbarState scrollbar
        -f64 scroll_accum
        -Option last_click
        -Option drag_start
        +ContextMenu menu
        +TabUi tabs
    }

    App "1" *-- "1" WindowState : "win (当前活动窗口)"
    App "1" *-- "0..*" WindowState : "parked (按 WinId 停放)"
    App "1" *-- "1" WindowRegistry : "windows"
    WindowState ..|> WindowSlot : "implements"
    WindowState "1" *-- "1" Sched : "sched"
    WindowState "1" *-- "1" MouseUi : "mui"
```

### 3.2 `WinId` 与无碰撞跨窗口 `pane_id` 编码

在 [windows.rs](../../src/app/windows.rs) 中：
- `WinId` 是进程生命周期内单调递增、永不复用的 `u64`（首个窗口固定为 `0`）。
- 每个窗格的全局唯一 ID 采用半字位移命名空间：
  ```rust
  pub const WIN_SHIFT: u32 = usize::BITS / 2; // 64位平台为 32
  pub const fn pane_id(win: WinId, local: usize) -> usize {
      ((win as usize) << WIN_SHIFT) | local
  }
  pub const fn pane_window(pane: usize) -> WinId {
      (pane >> WIN_SHIFT) as WinId
  }
  ```
- **为什么这么设计？** 当 `win == 0` 时，高位全 0，`pane_id(0, local) == local`，单窗口场景下 `RIFT_PANE_ID`、MCP pane id 与历史行为 100% 兼容；多窗口场景下，全局注册表（`AgentRegistry`、`Review`、`Workflows`、MCP）只需以 `usize` 的 `pane_uid` 为键即可零冲突定位任意窗口的任意窗格，并通过位右移 `O(1)` 反查所属窗口（`wm_of_pane` / `locate_pane_global`）。

### 3.3 为什么选择 Swap-In 模型而非 `HashMap<WinId, WindowState>` 直接索引？

Rift 最初是单窗口架构，上百个子模块函数直接操作 `app.win.*`。引入多窗口时，若把所有窗口放进一个 `HashMap` 并把每个签名改成 `(app, win_id)`，不仅改造面巨大，还会制造大量借用检查器冲突。

Swap-In 模型将当前正在处理的窗口放在 `app.win`，其余窗口停放在 `app.parked: HashMap<WinId, WindowState>`。事件到达 `handle_window_event` 时，先经 `windows.id_of(&os_id)` 映射为 `WinId`，再调用 `self.activate(win_id)` 将目标窗口与 `self.win` 进行 `std::mem::swap`。这样所有现有代码继续无感地访问 `app.win`。

此外，`WindowSlot::take_shared_from` 优雅地处理了一个历史遗留问题：Agent Mission Control 停靠栏的进程全局数据（卡片状态、Autopilot 开关等）因历史原因存放在 `WindowState::agents_ui` 中。每次 `activate` 或 `remove_window` 发生窗口交换时，`active.take_shared_from(&mut prev)` 自动把这部分共享数据交换到新的活动窗口，确保每个窗口看到的代理面板状态完全一致。

```mermaid
sequenceDiagram
    participant Caller as 调用方 (window_event / with_window / each_window)
    participant App as App
    participant Slot as windows::activate / remove_window
    participant Active as app.win (原 Win 0)
    participant Parked as app.parked (含 Win 1)
    participant Reg as WindowRegistry

    Note over Caller,Reg: 场景 A: with_window(1, f) 临时切到窗口 1 执行操作
    Caller->>App: with_window(1, f)
    App->>App: 保存 back = self.win.id (0)
    App->>Slot: activate(&mut win, &mut parked, 1)
    Slot->>Parked: remove(&1) → next (Win 1)
    Slot->>Active: std::mem::swap(&mut win, &mut next)
    Slot->>Active: win.take_shared_from(&mut next) (迁移 agents_ui 共享态)
    Slot->>Parked: insert(0, next) (原 Win 0 停放)
    App->>App: 执行 f(self) (此时 app.win 是 Win 1)
    App->>Slot: activate(&mut win, &mut parked, back=0)
    Slot-->>Caller: 恢复 Win 0 为 app.win (若 Win 0 已被关则保持现状)

    Note over Caller,Reg: 场景 B: 关闭当前活动窗口 Win 0
    Caller->>Slot: remove_window(&mut windows, &mut win, &mut parked, 0)
    Slot->>Reg: reg.remove(0) → 按 MRU 返回下一焦点 Win 1
    Slot->>Parked: remove(&1) → replacement (Win 1)
    Slot->>Active: std::mem::swap(&mut win, &mut replacement)
    Slot->>Active: win.take_shared_from(&mut replacement)
    Slot-->>Caller: 返回被关闭的 Win 0 状态 (随后 drop 销毁 PTY/WebView/GPU)
```

**多窗口几何与焦点细节**（[window_ops.rs](../../src/app/window_ops.rs)）：
- **级联偏移**：`Cmd+N` (`new_window`) 继承当前聚焦本地窗格的 OSC 7 CWD（SSH 窗格的远端目录在本地无意义，显式丢弃为 `None`），新窗口与原窗口等大并向右下偏移 `CASCADE_STEP = 28` 逻辑像素。
- **防标题栏漂移**：`window_position()` 优先读取 `w.inner_position()` 而非 `outer_position()`，因为 `winit` 的 `with_position` 定位的是客户区（macOS 的 content rect），使用 `inner_position` 才能保证“保存 → 重启恢复”构成不动点，否则每次重启窗口会上移一个标题栏高度。
- **防外接屏拔出丢失**：恢复几何前调用 `geometry_visible(&g, &monitors)`，要求窗口与至少一块可用显示器的重叠区域宽高均不小于 `MIN_VISIBLE = 80`（或窗口本身尺寸），否则丢弃保存坐标交由系统重排；若平台不报告任何显示器信息（如 Wayland），则信任保存值。
- **调用方契约**：`open_window` 在创建并挂载新窗口后会显式 `app.activate(back)` 切回调用方原本的 `app.win`，同时 `windows.focus(id)` 已将新窗口设为 MRU 焦点，保证不会破坏外层正在操作旧窗口的逻辑。

---

## 4. 延迟关闭队列（`close_queue`）与运行中进程退出确认

直接在一个 winit 事件回调（例如右键菜单点击、快捷键处理、`ConfirmModal::resolve`）深处销毁 `WindowState` 会引发极难调试的重入与状态不一致问题：例如当前函数返回后外层还会调用 `app.request_redraw()` 或访问 `app.win`。

因此，[window_ops.rs](../../src/app/window_ops.rs) 引入了**两阶段延迟关闭机制**：所有关窗请求只把 `(WinId, save_if_last)` 压入 `app.close_queue`（去重），统一由 `window_ops::flush_closes` 在 `ApplicationHandler::window_event` 末尾、`about_to_wait` 开头及菜单轮询后集中执行 `close_now`。

### 4.1 什么是“运行中进程”？

`pane_has_running_process(pane, agents)` 按如下精确语义判定：
1. 若 `pane.exited.is_some()`（shell 已退出，屏幕显示 `[process exited N]`）：直接返回 `false`。
2. 若 `agents.has_live(pane.id)`（该窗格内运行着受监管的 AI 编码代理）：返回 `true`。
3. 按 `PtyKind` 判定：
   - `PtyKind::Local(_)`：`shell_and_foreground()` 返回 `(shell_pid, fg_pid)` 且 `shell_pid != fg_pid`（前台有正在运行的作业，而非空闲 shell 提示符）。
   - `PtyKind::Ssh(_)`：恒为 `true`（活跃 SSH 连接）。
   - `PtyKind::Inert`：恒为 `false`（无头/脚本窗格）。

### 4.2 四级关闭粒度与多窗口退出流程

```mermaid
flowchart TD
    Entry1["Cmd+W / 关闭分屏<br/>close_active_pane"] --> CheckLastPane{"单标签且单分屏?"}
    CheckLastPane -- "是" --> ReqCloseNoSave["request_close(win, confirm=true, save_if_last=false)"]
    CheckLastPane -- "否" --> CheckSinglePane{"当前标签仅 1 分屏?"}
    CheckSinglePane -- "是" --> ReqCloseTab["tabs::request_close_tab"]
    CheckSinglePane -- "否" --> CheckPaneProc{"pane_has_running_process?"}
    CheckPaneProc -- "是" --> ShowPaneConfirm["ConfirmModal: show_close_pane<br/>(default=Cancel, 400ms ENTER_GUARD)"]
    CheckPaneProc -- "否" --> ForcePane["force_close_pane"]
    ShowPaneConfirm -- "用户选 Close pane" --> ForcePane

    Entry2["标签关闭按钮 / Cmd+Shift+W"] --> ReqCloseTab
    ReqCloseTab --> LastTab{"tab_count <= 1?"}
    LastTab -- "是" --> ReqCloseNoSave
    LastTab -- "否" --> CheckTabProc{"tab_running_processes > 0?"}
    CheckTabProc -- "是" --> ShowTabConfirm["ConfirmModal: show_close_tab"]
    CheckTabProc -- "否" --> CloseTabNow["tabs::close_tab"]
    ShowTabConfirm -- "用户选 Close tab" --> CloseTabNow

    Entry3["窗口关闭按钮 / CloseRequested<br/>request_close_active"] --> ReqCloseSave["request_close(win, confirm=true, save_if_last=true)"]
    ReqCloseNoSave --> CheckWinProc{"confirm && window_running_processes > 0?"}
    ReqCloseSave --> CheckWinProc
    CheckWinProc -- "是" --> ShowWinConfirm["在目标窗口弹出 show_close_window<br/>并 focus_window(id)"]
    CheckWinProc -- "否" --> PushQueue["入队 close_queue.push((id, save_if_last))"]
    ShowWinConfirm -- "用户选 Close window" --> PushQueueNoConfirm["request_close(win, confirm=false, save_if_last)"] --> PushQueue

    Entry4["Cmd+Q / Ctrl+Shift+Q / 菜单 Quit<br/>request_quit"] --> CheckAllProc{"all_running_processes(app) > 0?"}
    CheckAllProc -- "否" --> QuitNow["window_ops::quit<br/>save_all() -> event_loop.exit()"]
    CheckAllProc -- "是" --> ShowQuitConfirm["activate_focused()<br/>show_quit(running, windows.len)"]
    ShowQuitConfirm -- "用户选 Quit rift" --> QuitResolve["confirm::resolve(Quit)<br/>1. 先 save_all() 保存全部完整窗口<br/>2. 所有 WinId 入队 close_queue (save_if_last=false)"]
    QuitResolve --> Flush

    PushQueue --> Flush["window_ops::flush_closes (事件处理末尾/about_to_wait)"]
    Flush --> LoopPop{"close_queue.pop()"}
    LoopPop -- "剩余窗口 > 1" --> RemoveOne["windows::remove_window + drop(WindowState)<br/>按 MRU 聚焦下一窗口"] --> LoopPop
    LoopPop -- "最后 1 个窗口" --> CheckSave{"save_if_last?"}
    CheckSave -- "是" --> SaveLast["save_all(app)"] --> ExitLoop["event_loop.exit()"]
    CheckSave -- "否" --> ExitLoop
```

**关键设计细节**：
- **`save_if_last` 的精妙区分**：点窗口关闭按钮或 `CloseWindow` 时 `save_if_last = true`（关闭最后一个窗口会保存当前布局）；但通过 `close_active_pane` / `Cmd+W` 关掉最后一个窗格或标签页时 `save_if_last = false`（避免用户主动清空所有标签退出时覆盖掉原本有价值的会话）。
- **多窗口退出确认时的保存时机**：在 [ui/confirm.rs](../../src/ui/confirm.rs) 的 `ConfirmAction::Quit` 分支中，必须先在所有窗口仍存活时调用 `window_ops::save_all(app)`，再把全部窗口 ID 以 `save_if_last = false` 压入 `close_queue`；若等到 `close_now` 关到最后一个窗口才保存，其余窗口早已被销毁，多窗口会话就会丢失！
- **防误触护栏（`ENTER_GUARD = 400ms`）**：[ConfirmModal](../../src/ui/confirm.rs) 对所有危险确认默认选中 Cancel（`default_sel = 1`、`esc_choice = Some(1)`），且弹窗刚出现后的 **400 ms** 内忽略 `Enter` 和数字快捷键 `1..9`，防止用户正在快速敲回车时无意确认关闭或退出。

---

## 5. 事件循环（`about_to_wait`）、帧调度与渲染路径

### 5.1 `about_to_wait` 完整执行流程

每次 winit 处理完一批 OS 事件（或因 `wake()` / `WaitUntil` 定时器苏醒）后，进入 [lifecycle.rs](../../src/app/lifecycle.rs) 的 `about_to_wait`。该函数被拆为 `about_to_wait` 外壳与 `about_to_wait_inner` 主体，确保所有全局与逐窗口任务按严格依赖顺序执行：

```mermaid
flowchart TD
    Start(["about_to_wait(app, event_loop)"]) --> Flush1["1. window_ops::flush_closes"]
    Flush1 --> Focus1["2. activate_focused() & 计算初始 wake_at<br/>(有 shader/splash -> 16ms, 否则 IDLE_POLL_MS=1000ms)"]
    Focus1 --> InSplash{"startup_active?"}
    InSplash -- "是" --> RedrawAll["request_redraw_all() & 早退"]
    InSplash -- "否" --> MenuLoop["3. 排空 menubar.poll_event_ex()<br/>Quit -> request_quit | Action -> handle_menu_action"]
    MenuLoop --> Flush2["4. 再次 flush_closes & activate_focused()"]
    Flush2 --> GlobalPolls["5. 进程全局子系统轮询:<br/>mcp::host::poll<br/>update::ui::poll<br/>review::poll & workflow::poll (收紧 wake_at)<br/>review.busy -> min(250ms)<br/>ai::consent::maybe_prompt"]
    GlobalPolls --> EachWin["6. app.each_window(window_tick)"]

    subgraph WinTick["window_tick (每个窗口执行一次)"]
        WT1["browser::poll & SSH host-key 弹窗 / 连接结果"] --> WT2["ai::chat::poll & advisor.poll & PTY 写入背压 Toast"]
        WT2 --> WT3["app.process_all_output()<br/>(按时间预算解析 VT + AuditLog + sync_selection)"]
        WT3 --> PtyChanged{"pty_changed?"}
        PtyChanged -- "是" --> WT4["agents_rt.wake_poll()<br/>flush_all_responses() & update_title()<br/>observer / blocks / lazy error_detector<br/>OSC 52 剪贴板处理 & bell 提醒<br/>OSC 133;D 长命令通知 & OSC 9/777 路由<br/>TimeWarp 快照 (内部 100ms 节流)"]
        PtyChanged -- "否" --> WT5
        WT4 --> WT5["poll_async_panels (Git/Docker/CI/Port/Proc/Net/Sys/FM/Hist/Heat/HUD)<br/>mouse::tick (滚动条隐现 + 边界自动滚 + TabEvent 同步)<br/>error_notif.tick / teaching.poll / blocks_ui::tick / ai::inline::tick"]
        WT5 --> WT6["重绘调度决策:<br/>immediate? -> 立即 request_redraw<br/>has_shader (16ms) / slow_anim (100ms) 节拍<br/>cursor_blink (~2Hz, 仅 focused 且非 Block)<br/>PTY 突发节流 (PTY_FRAME_INTERVAL=8ms) + DEC 2026 同步等待"]
    end

    EachWin --> WinTick
    WinTick --> AgentsPoll["7. activate_focused() & agents::runtime::poll(&mut wake_at)"]
    AgentsPoll --> SetWait["8. set_control_flow(WaitUntil(wake_at))"]
    SetWait --> Backlog{"任意窗口 wm.has_backlog()?"}
    Backlog -- "是" --> SetPoll["覆盖为 ControlFlow::Poll<br/>(立即继续消费剩余字节, 渲染仍由 8ms 独立节流)"]
    Backlog -- "否" --> EndLoop(["返回 winit 休眠 / 等待事件"])
    RedrawAll --> Backlog
    SetPoll --> EndLoop
```

**为什么要把 `agents::runtime::poll` 放在 `each_window(window_tick)` 之后？**
因为 `window_tick` 会调用 `process_all_output()` 更新所有窗格的终端网格、活跃度 `PaneActivity` 并通过 `route_notifications` 喂入 OSC 9/777 信号；在 `pty_changed` 时还会调用 `app.agents_rt.wake_poll()` 立刻唤醒原本 1000 ms 间隔的空闲轮询。将 `agents::runtime::poll` 放在最后，可以确保代理状态机在同一 tick 内直接消费刚到达的最新屏幕内容，延迟最小化。

### 5.2 `ControlFlow` 与 `wake_at` 调度状态机

为了兼顾**高吞吐输出流畅度**（120Hz）与**空闲时零 CPU 功耗**，[lifecycle.rs](../../src/app/lifecycle.rs) 在 `Sched` 中维护了多档独立节拍，所有子系统共同对 `wake_at` 取最小值（`wake_at = wake_at.min(...)`），最后由 `has_backlog()` 决定是否切换到 `ControlFlow::Poll`：

| 节拍常量 / 条件 | 间隔 | 触发来源 | 目的 |
|---|---:|---|---|
| `ControlFlow::Poll` | 0 ms | 任意窗口 `wm.has_backlog()` | VT 解析时间预算耗尽、仍有字节滞留在 `carry`，立即回归继续解析 |
| `PTY_FRAME_INTERVAL` | 8 ms | `pty_changed` 且未满 8 ms | 将突发 PTY 输出合并为 ~120Hz 渲染，不被 `slow_anim` 拖慢到 100 ms |
| `SHADER_ANIM_INTERVAL` | 16 ms | `!occluded` 且 `renderer.shader.animating` 或 `startup_active` | GPU/CPU 特效与启动动画 ~60Hz 驱动（窗口被遮挡时自动停摆） |
| `SPINNER_ANIM_INTERVAL` | 100 ms | `!occluded` 且 `agents_anim` / `ssh_pending` / `ai_waiting` / `tutorial_anim` / `async_loading` | 加载动画与流式 AI 状态指示 10Hz 节流 |
| `PRESENT_RETRY_INTERVAL` | 250 ms | `PresentOutcome::Unavailable` 或 `softbuffer::buffer_mut` 暂时失败 | 表面遮挡/超时退避，杜绝 `RedrawRequested` 100% CPU 空转 |
| `blink_phase_and_next()` | ~500 ms (~2Hz) | `cursor_blink && window_focused && Bar/Underline && !scrolled_back` | 新建/后台窗口初始 `window_focused = false`，非聚焦窗口**零 2Hz 唤醒**且不误压制长命令桌面通知 |
| `IDLE_POLL_MS` | 1000 ms | 完全空闲 | `<= 1/s` 安全网兜底；平时全靠 `wake::wake()` 立即唤醒 |

```mermaid
stateDiagram-v2
    [*] --> Idle : "应用就绪, 无活动任务"

    state "Idle (WaitUntil <= 1000ms)" as Idle
    state "CursorBlink (WaitUntil next_phase ~500ms)" as CursorBlink
    state "SlowAnim (WaitUntil 100ms)" as SlowAnim
    state "ShaderOrSplash (WaitUntil 16ms)" as ShaderAnim
    state "PtyThrottle (WaitUntil last_redraw + 8ms)" as PtyThrottle
    state "SyncHold (WaitUntil now + sync_remaining <= 150ms)" as SyncHold
    state "OccludedOrUnavailable (停帧或 250ms 退避)" as Occluded
    state "ParseBacklog (ControlFlow::Poll)" as ParseBacklog

    Idle --> CursorBlink : "focused 且光标为 Bar/Underline"
    CursorBlink --> Idle : "失焦 / 切回 Block / 向上回滚"

    Idle --> SlowAnim : "agents/ssh/chat/tutorial/async_panel 动画"
    SlowAnim --> Idle : "异步任务与动画结束"

    Idle --> ShaderAnim : "开启 CRT/Neon/Matrix 等动画特效"
    ShaderAnim --> Idle : "关闭特效"

    Idle --> Occluded : "Occluded(true) 或表面暂不可用 (Unavailable)"
    Occluded --> Idle : "Occluded(false) 或 250ms 退避后恢复"

    Idle --> PtyThrottle : "pty_changed 且距上次重绘 < 8ms"
    PtyThrottle --> Idle : "8ms 到期触发 redraw 并清 redraw_pending"

    PtyThrottle --> SyncHold : "单分屏 DEC 2026 同步中且无 UI 覆盖层"
    SyncHold --> PtyThrottle : "同步结束 / 超时 / 打开覆盖层绕过"

    PtyThrottle --> ParseBacklog : "process_all_output 解析预算耗尽 (has_backlog)"
    Idle --> ParseBacklog : "高吞吐爆发 (cat/yes) 触发 backlog"
    ParseBacklog --> PtyThrottle : "carry 与队列排空 (!has_backlog)"
```

### 5.3 初始挂载同步、DEC 2026 同步保护、遮挡退避与 GPU 零上传快路径

[lifecycle.rs](../../src/app/lifecycle.rs) 在窗口挂载与 `redraw` 中有四个极其关键的工程护栏：

1. **窗口首次挂载即同步真实尺寸**：`attach_window` 在绑定 OS 窗口与 GPU/CPU 表面后立即按 `window.inner_size()` 调用一次 `handle_resize`，确保在首个 `WindowEvent::Resized` 到达前（如平铺窗口管理器或恢复异形会话几何时），PTY `TIOCSWINSZ` 与终端网格列行已 100% 匹配物理窗口。
2. **有条件的 DEC 2026 同步挂起**：当终端程序发出同步更新序列（`CSI ? 2026 h`）时，仅在**单分屏（`pane_count() == 1`）且 `!ui_bypasses_sync_hold(app)`** 时才推迟整帧绘制（设置 `sched.redraw_pending = true` 并等待 `sync_remaining()`，最长约 150 ms）。一旦存在多分裂窗格，或者任何弹窗/菜单/侧栏/IME 正在显示，同步挂起立刻绕过，绝不会因为某个 TUI 程序的同步帧卡住用户正在操作的覆盖层或相邻分屏。
3. **遮挡感知与三态表面退避**：`WindowEvent::Occluded(true)` 置位 `win.occluded` 暂停所有窗口重绘请求（后台 VT 解析照常消费以防填满 PTY 背压）；`Occluded(false)` 恢复曝光时立即清退避、置 `mark_ui_dirty()` 并重绘。若在不发送 `WindowEvent::Occluded` 的平台上 `wgpu` 返回 `PresentOutcome::Unavailable`（`Occluded`/`Timeout`），则保留 `mark_ui_dirty()` 并启动 250 ms 退避（`sched.note_unavailable`），只有 `PresentOutcome::Reconfigured`（`Outdated`/`Lost`）才立即请求下一帧重绘，兼顾零鬼影与零 CPU 空转。
4. **GPU 路径零字节 UI 上传快路径**：
   - 在 GPU 模式下，终端文本由 `wgpu` 实例化管线直接绘制，UI 覆盖层/标签栏/命令块先绘入可复用的 `app.win.ui_buf: Vec<u32>` 再按行 diff 上传为叠加纹理。
   - 当满足 `!special_mode && gpu_text_frame && ui_valid && !dyn_ui && !app.win.ui_had_extras && !app.win.renderer.ui_dirty()`（由 `has_dynamic_ui` 判定无弹窗/菜单/侧栏/Toast/IME/OSC 133 命令块）时，直接走 `renderer.render_terminal_only` + `gpu.render_scene_status(..., None, ...)`：**0 字节 CPU UI 缓冲写入、0 字节 GPU UI 纹理上传**。
   - `ui_had_extras` 记录上一帧是否绘制过动态 UI，保证从“有弹窗”回到“纯终端”的那一帧一定会重绘一次干净的透明 UI 层。

---

## 6. 覆盖层 Z-Order 体系与输入分层（键盘 / 鼠标 / IME）

### 6.1 严格五层 Z-Order 覆盖层栈

Rift 内置超过 25 个弹窗、工具面板、右键菜单与停靠侧栏。为杜绝“弹窗叠罗汉”“背景误点穿透到终端”“关闭面板后后台 `BgTask` 泄漏”等问题，[overlays.rs](../../src/app/overlays.rs) 建立了单一事实来源（Single Source of Truth）的五层模型 `OverlayLayer`（数值越大优先级越高），**帧渲染（`paint_frame_into_buffer` 按 `active_modal` 单路绘制）、键盘拦截（`try_intercept`）、鼠标点击/移动/滚轮捕获、IME 提交（`ime::commit_text`）全部严格遵守同一优先级序**：

```mermaid
flowchart TB
    L4["Layer 4: BlockingModal<br/>active_blocking()"]
    L4A["Strict Blocking (永不点背景关闭, 阻塞菜单栏与退出快捷键):<br/>1. Confirm (ConfirmModal 去重队列)<br/>2. ExecPreview (高危命令预览)"]
    L4B["Dialog Blocking (点面板外背景可关闭):<br/>3. SshDialog &nbsp; 4. WebViewDialog"]

    L3["Layer 3: FullOverlay (单槽互斥, active_modal() 单路渲染)<br/>打开新面板前统一调 close_active_modals()"]
    L3List["Tutorial · Workflow · TimeWarp · UiGallery · ObserverSummary · Welcome<br/>Preferences · CommandPalette · Search · CompareView · FileManager<br/>GitPanel · Cicd · Heatmap · Docker · NetworkMonitor · ProcessTree<br/>McpOverlay · PolicyLog · Review · SystemInfo · PortDashboard · RegexPlayground · History"]

    L2["Layer 2: TransientPopover<br/>ContextMenu · TabContextMenu · TabRename · InlineAi Popover · Queue倒计时Esc"]

    L1["Layer 1: BrowserEditing<br/>内嵌浏览器地址栏编辑态 (win.browser.editing)"]

    LDock["Docked Sidebars & Inline Autocomplete<br/>Agents Mission Control 停靠栏 · AI Chat 侧栏 · Autocomplete 候选浮层"]

    L0["Layer 0: Terminal<br/>活动 Pane PTY / 广播到当前 Tab 所有 Pane"]

    L4 --> L4A
    L4 --> L4B
    L4 -. "无活跃阻塞模态" .-> L3
    L3 --- L3List
    L3 -. "无全屏/主模态" .-> L2
    L2 -. "无瞬时浮层" .-> L1
    L1 -. "未编辑地址栏" .-> LDock
    LDock -. "未聚焦侧栏/补全" .-> L0
```

**关键工程设计**：
- **互斥清理 `close_active_modals` 与目标丢失 IME 自动排空**：打开任意 `FullOverlay` 前调用 `close_active_modals`，不仅会隐藏其他 20+ 个非阻塞模态与瞬时浮层，还会：1) `clear_all_drags()` 取消任何进行中的拖拽；2) 撤销未提交的 `CommandPalette` 实时主题/特效预览（`sync_palette_preview`）；3) 对所有异步 dev-tool 面板调用 `.cancel()` 立即取消在途后台线程任务；4) `clear_ime()` 清空组合文本；5) 若退出了 `Tutorial` 或 `TimeWarp` 全屏视图则 `renderer.invalidate_all()` 强制重绘整屏。对于任何轻量内联输入目标（标签重命名、Cmd+K 弹层、浏览器地址栏、AI Chat 侧栏、Mission Control 输入框）在键鼠/菜单切换中失去焦点时，`clear_ime_if_target_lost` 也会立即清空残留的 `ime_preedit`，防止半截拼音/假名泄漏回底层终端。
- **精准背景命中（`modal_panel_rect_for`）**：过去使用固定的屏幕四周 10% 边距判定“点击背景关闭”，在超宽屏或侧边抽屉（如 `FileManager`、`History` bottom sheet）下极易误关或点不动。现在每个 `OverlayId` 的命中矩形与 UI Kit 的 `render()` 布局公式逐像素对齐（`Confirm` 与 `Preferences` 更直接缓存渲染时的 `panel_rect()`）。
- **面板命令安全闸门（`execute_panel_command`）**：从历史搜索、命令面板、文件管理器或 Docker 面板执行 shell 命令时（所有动态路径/容器参数均先经 `workflow::deliver::shell_quote` 单引号安全转义并带 `--` 选项分隔符），绝不盲目写 PTY，必须依次通过五道检查：窗格未退出 → 非 alt-screen → 若有 OSC 133 则必须正处于空闲 shell 提示符且当前命令行无未清空输入（否则检查 `shell == fg`）→ 经 `ExecPreview::check_for_enter` 拦截危险命令（暂存于 `exec_preview_pending`，用户确认后才真正写入并记录 `observer`/`audit`）。

### 6.2 键盘输入 7 步分层与 Keymap 透传策略

从 [app/mod.rs](../../src/app/mod.rs) 的 `WindowEvent::KeyboardInput` 进入，先做一次最高优先级的退出热键检查（macOS `Cmd+Q` / Linux&Windows `Ctrl+Shift+Q`，且非 repeat、`!overlays::active_strict_blocking(app)` 即无 `ConfirmModal` 或 `ExecPreview` 阻塞时触发 `window_ops::request_quit`），随后进入 [shortcuts.rs](../../src/app/shortcuts.rs) 的 `handle_key`：

```mermaid
flowchart TD
    In(["winit KeyEvent (Pressed / Repeat)"]) --> QuitCheck{"Cmd+Q (macOS) 或<br/>Ctrl+Shift+Q (非macOS)?"}
    QuitCheck -- "是 (且无 Strict Blocking)" --> DoQuit["window_ops::request_quit()"] --> EndQuit(["消费结束"])
    QuitCheck -- "否" --> Step0{"0. ime_suppresses_key?<br/>(preedit 非空且无 Cmd/Ctrl,<br/>文本/Space/Enter/Esc/Tab/BS/Del/方向键)"}
    Step0 -- "是" --> EndIME(["静默吞掉, 留给 OS IME"])

    Step0 -- "否" --> Step1{"1. overlays::try_intercept<br/>(BlockingModal > FullOverlay ><br/>TransientPopover > BrowserEditing ><br/>Docks > Autocomplete)"}
    Step1 -- "消费" --> End1(["结束"])
    Step1 -- "透传" --> Step1b{"1b. blocks_ui::on_key<br/>1c. ai::inline::on_key<br/>(Cmd+K / Tab 接受修复 / Esc)"}
    Step1b -- "消费" --> End1

    Step1b -- "透传" --> Step2{"2. Keymap 查找<br/>lookup_event (Action)<br/>lookup_extended (ExtendedAction)"}
    Step2 -- "命中" --> GuardCheck{"chord.is_program_chord()<br/>&& guard == Passthrough<br/>&& app_owns_keys?"}
    GuardCheck -- "否 (允许执行)" --> RunAct["run_action / run_extended_action<br/>(非缩放/调强度类忽略 repeat)"] --> End2(["结束"])
    GuardCheck -- "是 (让路给 TUI)" --> Step2b

    Step2 -- "未命中" --> Step2b{"2b. 遗留 Ctrl+Space 补全?<br/>(!app_owns_keys && at_shell_prompt)"}
    Step2b -- "是" --> AutoComp["trigger_autocomplete()"] --> End2
    Step2b -- "否" --> Step2c{"2c. panes::try_pane_shortcut<br/>(浏览器聚焦时接管 Cmd+W/[/]/R/L;<br/>否则执行分屏导航/缩放/交换/关闭)"}
    Step2c -- "消费" --> End2

    Step2c -- "透传" --> Step34["3/4. 若有选区且非修饰键/非回滚键:<br/>clear_selection()"]
    Step34 --> Step5{"5. Shift+PgUp/PgDn/Home/End?<br/>(!ctrl && !is_alt_screen)"}
    Step5 -- "是" --> Scroll["scroll_terminal_visual (半页/顶/底)"] --> End5(["结束"])

    Step5 -- "否" --> Encode["input::encode_key(event, mods, EncodeOpts)<br/>& note_forwarded(physical_key)"]
    Encode -- "None" --> EndNone(["忽略"])
    Encode -- "Some(bytes)" --> DeadCheck{"Enter 且 pane.exited.is_some()?"}
    DeadCheck -- "是" --> CloseDead["close_active_pane()"] --> End7(["结束"])
    DeadCheck -- "否" --> Step6{"6. 是 Enter (\\r 或 CSI 13u)?"}
    Step6 -- "是" --> EnterHooks["ai::inline::on_enter (#自然语言)?<br/>ExecPreview::check_for_enter 危险命令拦截?<br/>observer / blocks / audit / teaching 钩子"]
    EnterHooks -- "被拦截" --> End6(["等待确认或 AI 生成"])
    EnterHooks -- "放行" --> Step7
    Step6 -- "否" --> Step7["7. scroll_on_input 滚到底 + reset_cursor_blink<br/>写入 active_pane (或 broadcast 全部 pane)<br/>立即 process_all_output + request_redraw"]
    Step7 --> End7
```

**Keymap（[keymap.rs](../../src/app/keymap.rs)）的核心设计哲学**：
- **平台命名空间隔离**：macOS 默认使用 `Cmd`（`cmd`/`mod`），不会与任何终端程序冲突；Linux/Windows 默认使用 `Ctrl+Shift+*`，把纯 `Ctrl+<letter>` 和 `Alt+<letter>` 留给 readline/vim/emacs（甚至有单元测试 `linux_defaults_leave_readline_chords_alone` 强制锁死这一约束）。
- **`Guard` 与 `is_program_chord()` 精妙配合**：
  - `app_owns_keys(app)` 在前台程序启用**备用屏（vim/tmux/less）、Kitty 键盘协议或鼠标上报**三者之一时为真。
  - `Chord::is_program_chord()` 定义为 `(ctrl || alt) && !sup && !(ctrl && shift)`。之所以把 `Ctrl+Shift+*` 排除在 program chord 之外，是因为传统终端编码无法区分 `Ctrl+Shift+D` 与 `Ctrl+D`——若让它透传回 `encode_legacy`，反而会误发 `^D`（EOF）把用户的 TUI 或 shell 杀掉！
  - `Guard::Essential` 动作（复制、粘贴、新建/关闭标签、新建/关闭窗口、标签切换、`Tab1`..`Tab9`、字号缩放、Mission Control）始终由 Rift 接管；`Guard::Passthrough` 动作在 `app_owns_keys` 且属于 program chord 时让路给前台程序。
- **两趟构图确保用户覆盖必胜**：`Keymap::build` 先按 `pass_user = false` 写入所有内置默认绑定，再按 `pass_user = true` 写入 `[keybindings]` 用户覆盖，同时从另一张表（`map` / `ext_map`）中移除冲突键。支持单键或数组形式，空串 / `"none"` / `"unbound"` 可解绑任意快捷键；`chord_of` 优先取 `key_without_modifiers()` 解决 macOS Option 组合键（如 Option+C 变成 `ç`）无法匹配的问题。
- **按键释放转发与失焦清理**：`handle_key_release` 仅在 `input::take_forwarded(physical_key)` 为真且 `kitty_flags & 2 != 0` 时编码发送 release 序列，避免被快捷键消费的按键向 PTY 发送孤立的释放事件；`WindowEvent::Focused(false)` 时同步重置窗口修饰键状态 `win.modifiers = ModifiersState::default()` 与 `cmd_held`，消除 `Cmd+Tab` 切窗后修饰键粘滞问题。

### 6.3 鼠标事件统一路由（点击 / 移动 / 滚轮）

鼠标交互分布在 [app/mod.rs](../../src/app/mod.rs)（顶层分发）、[app/overlays.rs](../../src/app/overlays.rs)（模态捕获）、[app/mouse.rs](../../src/app/mouse.rs)（选区/滚动条/菜单/滚轮）、[app/tabs.rs](../../src/app/tabs.rs)（标签栏）和 [app/panes.rs](../../src/app/panes.rs)（分割线）：

```mermaid
flowchart TD
    Ev(["鼠标事件<br/>MouseInput / CursorMoved / MouseWheel"]) --> M1{"1. overlays 统一捕获<br/>handle_mouse_input / move / wheel"}
    M1 -- "有 BlockingModal / FullOverlay" --> M1End(["完全截获, 绝不泄漏到底层终端"])
    M1 -- "无模态" --> SplitType{"事件类型"}

    SplitType -- "MouseInput (Left Press)" --> LPop{"2. 瞬时浮层优先于停靠栏:<br/>TabContextMenu -> PaneContextMenu<br/>-> InlineAi Popover -> TabRename 外部提交"}
    LPop -- "消费" --> DoneM(["结束"])
    LPop -- "透传" --> LDock{"3. 停靠侧栏:<br/>AI Chat -> Agents Dock -> Browser"}
    LDock -- "消费" --> DoneM
    LDock -- "透传" --> LChrome{"4. Review Chip (按窗口过滤) / 滚动条 / InlineAi 行内按钮"}
    LChrome -- "消费" --> DoneM
    LChrome -- "透传" --> LRegion{"坐标区域"}
    LRegion -- "y < tab_bar_height" --> TabPress["tabs::press (统一 mcp_reserve_px 布局:<br/>点击/双击重命名/+/×/滚标/启动拖拽)"]
    LRegion -- "非终端区域 (HUD等)" --> DoneM
    LRegion -- "终端区域" --> BorderHit{"命中分屏分割线?"}
    BorderHit -- "是" --> BorderAct["双击 300ms 均分 / 否则 dragging_border = Some"]
    BorderHit -- "否" --> FocusPane["聚焦点击窗格 focus_pane_idx<br/>(聚焦后重新读取该窗格 mouse_mode!)"]
    FocusPane --> BlkClick{"blocks_ui::on_click?"}
    BlkClick -- "是" --> DoneM
    BlkClick -- "否" --> CmdUrl{"Cmd+Click 且命中有 URL?"}
    CmdUrl -- "是" --> OpenUrl["WebView 打开 (Shift 或无 webview 则系统浏览器)"]
    CmdUrl -- "否" --> AppMouse{"mouse_mode != None<br/>&& !Shift 绕过?"}
    AppMouse -- "是" --> SendMouse["MouseTracker 编码 Press 写入 PTY"]
    AppMouse -- "否" --> BeginSel["mouse::begin_selection<br/>(单击/双击选词/三击选行/Alt块选/Shift扩展)"]

    SplitType -- "MouseInput (Right / Middle)" --> RMB{"标签栏 -> tabs::right_click / middle_click<br/>窗格内 -> mouse_mode 且无 Shift 则上报 PTY<br/>否则右键开 ContextMenu / 中键粘贴"}

    SplitType -- "CursorMoved" --> CMFlow["若无终端/分割线/滚动条/标签拖拽 -> 交给 Docks<br/>-> 菜单/滚动条(含折叠块视觉坐标)/标签拖拽 -> 分割线实时 resize<br/>-> 仅计算一次 content_area & pane_layouts<br/>-> 悬停高亮 / URL / blocks / update_cursor_icon<br/>-> 拖选扩展 或 1002/1003 移动上报"]

    SplitType -- "MouseWheel" --> WheelFlow["Docks (Agents/Chat) -> 右键菜单滚动<br/>-> 标签栏横向滚动 (tabs::scroll_by)<br/>-> 命中悬停窗格 (不抢键盘焦点!):<br/>1) mouse_mode && !Shift -> 按钮 64/65<br/>2) alt_screen && alt_scroll -> 上/下方向键<br/>3) 正常屏 -> scroll_terminal_visual (跨折叠块原子步进)"]
```

**鼠标层值得称道的细节**：
- **拖拽防冻结保护**：在 `CursorMoved` 中，如果 `term_drag_active`（正在拖选文本、拖分割线、拖滚动条、拖标签或 TUI 鼠标按键已按下），会**跳过** AI Chat / Agents / Browser 三个停靠栏的拦截，确保鼠标在拖拽过程中滑入侧栏区域时不会卡死或丢事件。
- **聚焦后重读 `mouse_mode`**：左键点击非活动分屏时，先 `focus_pane_idx` 切换焦点（同时发 DECSET 1004 `\x1b[O`/`\x1b[I`、清选区、清 IME、重置 `mouse_tracker`），然后再读取新聚焦窗格的 `mouse_mode`，避免把旧窗格的鼠标协议错误应用到新窗格。
- **Release 与 Press 严格配对**：释放左右中键时，仅当 `mouse_tracker.pressed() == Some(btn)` 才发送释放序列（不检查 Shift 键是否提前松开），杜绝幽灵 Release 或 `mouse_tracker` 状态卡死。
- **Shift 绕过鼠标上报的选区语义**：在 `tmux`/`vim` 中按住 Shift 左键拖动是绕过 TUI 鼠标上报进行终端选区的惯例。`should_extend_selection` 特别区分了 `mouse_reporting == true` 的情况：此时只有当前**已有活跃选区**才扩展，不会拿上一次陈旧的 `last_click` 莫名其妙拉出一大段选区。
- **亚行触控板滚动累积（`pixel_lines`）**：每次触控板像素增量累加到 `mui.scroll_accum`，除以行高 `cell_h` 取整行后保留余数；一旦滑动方向反转立刻清零余数，消除“反向轻滑被旧余数抵消”的迟滞感。
- **安全粘贴（`paste_text`）**：所有剪贴板与拖放文件粘贴先经 `selection::sanitize_paste` 清洗；当目标 shell **未开启 bracketed-paste 模式（`\x1b[200~`）且文本包含换行符**时，强制弹出 `ConfirmModal` 确认，防止多行脚本瞬间逐行执行。

### 6.4 IME 组合文本与严格分屏裁切

[ime.rs](../../src/app/ime.rs) 解决了终端模拟器中最常见的 CJK 输入法痛点：
- **输入抑制**：当 `ime_preedit` 非空且未按 `Cmd`/`Ctrl` 时，`shortcuts::ime_suppresses_key` 拦截字符、空格、回车、退格、Esc、Tab、Delete 和方向键，防止组合态下的选词按键泄漏到 PTY 或关闭底层弹窗。
- **同构提交路由**：`ime::commit_text` 严格复用 `OverlayLayer` 的顺序（`BlockingModal` → `FullOverlay` → `TransientPopover` → `BrowserEditing` → `Docks` → `Terminal`）。非文本类模态（如 `Welcome`、`GitPanel`、`Review`）会直接丢弃提交文本，绝不穿透到背后的 shell。
- **零 IPC 抖动锚点**：`set_cursor_area` 将物理像素 `(x, y, w, h)` 缓存在 `win.ime_area`，仅当坐标真正变化时才调用 `window.set_ime_cursor_area`，并且覆盖层输入框（搜索栏、命令面板、历史搜索、正则演练场、WebView 对话框、浏览器地址栏、AI Chat、Mission Control、Workflow；`SshDialog` 则锚定于面板底部输入条）各自在渲染时上报候选窗定位矩形。
- **分屏裁切与组合字符宽度**：`render_preedit_clipped` 使用 `preedit_box_bounds` 将内联组合框严格钳制在活动分屏的 `[pane_rect.x, pane_rect.x + pane_rect.width)` 之内，绝不跨越分割线污染相邻分屏；宽度计算基于 `UnicodeWidthChar::width().unwrap_or(0)`，正确处理 CJK 双宽字符和零宽组合重音符（例如 `e\u{0301}` 占 1 列而非 2 列），并绘制 1px 基线下划线 + 2px 活动子句高亮下划线（或 2px 插入符竖线）。

---

## 7. 配置系统、手写 TOML 与 OSC 52 安全边界

### 7.1 配置结构、路径与主题迁移

[config/mod.rs](../../src/config/mod.rs) 定义了全局 `Config` 结构体与全部默认值（`font_size = 15.0`、`cols = 120`、`rows = 36`、`opacity = 0.92`、`window_padding_x = 10.0`、`window_padding_y = 6.0`、`scrollback_lines = 10_000`、`notify_after_secs = 10.0`、`copy_on_select = !macos`、`scroll_on_input = true`、`restore_session = true`、`check_updates = false`、`osc52 = WriteOnly`、`ai_auto_fix = false` 直到用户同意 AI）。

路径查找优先级：
1. CLI `--config PATH`（`CONFIG_PATH_OVERRIDE`）
2. `~/.config/rift/config.toml`（主路径）
3. `~/.config/rterm/config.toml`（历史更名向后兼容回退）

**默认主题平滑迁移与 WCAG 选区配色**：
- 新配置默认使用旗舰主题 `DEFAULT_THEME = "rift-neon"`；但如果磁盘上存在**不包含 `[general] theme` 键的旧配置文件**，`parse_toml_config` 会自动保留 `LEGACY_THEME = "catppuccin-mocha"` 避免升级后老用户配色突变。同时，在 `compute_saved` 首次生成新文件时，即使 `theme` 未改也会主动插入 `theme = "rift-neon"`，防止下次启动被误判为老文件而退回 `catppuccin-mocha`。
- 内置 10 套主题（`rift-neon`、`catppuccin-mocha`、`hacker-green`、`dracula`、`nord`、`solarized-dark`、`tokyo-night`、`cyberpunk`、`gruvbox`、`monokai`），支持 `[theme.custom]` 覆写 `fg`/`bg`/`cursor`/`selection_bg`/`selection_fg`。未显式指定选区颜色时，`Theme::selection_bg()` 按相对亮度将主题强调色混入背景并逐步回退混合比直到与前景色对比度 `>= 4.0`；`Theme::selection_text()` 保证选中文字与选区背景满足 `MIN_SELECTION_CONTRAST = 2.5`，不足时自动切换为对比度更高的主题前景/背景或黑白。

**字体快速校验与排序**：
- `resolve_font_path` 按 `font_path` → `font_family` → 内置系统等宽字体候选的顺序解析。
- `font_file_ok` **只读前 12 字节**校验 TrueType/OpenType (`0x00010000`/`OTTO`/`true`/`typ1`) 或 `.ttc` (`ttcf`) 魔数与表数量最小长度，避免在 `FontManager` 正式加载前把几十 MB 的系统 `.ttc` 合集完整读入内存两遍。
- `search_dir_for_font`（最大递归深度 `MAX_DEPTH = 4`）通过 `rank_font_candidate` 对文件名打分，使 Regular/Nerd Font Regular 永远排在 Medium(+20)、Light(+40)、Bold(+100)、Italic(+200) 之前。

### 7.2 手写 TOML 解析与 Diff-Merge 就地保存

[config/toml.rs](../../src/config/toml.rs) 不依赖 `toml` / `serde`，手写了两套互补引擎：

1. **容错加载器（`parse_toml` → `parse_toml_config`）**：
   - 自动剥离 UTF-8 BOM (`\u{feff}`)，`comment_start` 在单双引号外识别 `#` 注释，字符串反转义完整支持标准 TOML `\uXXXX` 与 `\UXXXXXXXX` Unicode 码位；
   - 通过 `bracket_delta` 支持跨行数组，并通过 `split_array_items` 在引号与嵌套括号感知下拆分元素（例如 `[agents.custom.*]` 的 `args = ["--tools", "read,grep"]` 中引号内逗号不会误拆）；
   - 支持顶层点分键（`general.font_size = 22`）及多个历史顶层兼容键；
   - 所有数值全部经范围钳制函数（`FONT_SIZE_RANGE = (6.0, 72.0)`、`OPACITY_RANGE = (0.2, 1.0)`、`COLS_RANGE = (10, 1000)`、`ROWS_RANGE = (10, 500)`、`PADDING_RANGE = (0.0, 200.0)`、`scrollback_lines <= 1_000_000`），且对 `NaN`/`Infinity` 回退安全默认值；
   - **安全原则**：环境变量中的 LLM API Key 绝不会自动开启 AI（`finish_llm` 仅在 `[llm]` 显式配置或 `ai_consent == Cloud` 时才使用主机严格匹配的环境变量），且 `compute_saved` 永不把 `api_key` 写入文件。

2. **括号深度感知的 Diff-Merge 就地保存（`try_save_config` → `compute_saved` → `apply_edit`）**：
   - 不整文件重序列化！先重新解析磁盘现有内容得到 `base`，仅对 `config` 与 `base` 真正发生差异的受管键生成 `EditOp::{Set, Remove}` 列表；若无差异直接返回 `None` 零写盘。
   - `scan_toml` 跟踪跨行方括号深度（`bracket_depth`）：不仅能防止跨行数组内部形如 `[foo]` 的元素被误识为新 section 头，还能在更新跨行数组键时整段替换其全部续行而不留下尾部语法残片。
   - 保持原始换行符（LF/CRLF）、缩进、行尾注释、未知节（如 `[theme.custom]`、`[agents.custom.*]`）；当用户在 UI 中切换 `[llm] api_url` / `provider` 到新提供方（或本地 loopback 模型）时，自动生成 `EditOp::Remove("llm", "api_key")` 清除旧端点的磁盘明文密钥，防止旧云端密钥跨域泄露到新端点；同时补全全部受管键的 `fallback_sections`，防止历史顶层键产生重复遮蔽。
   - 写盘统一走 `config::write_atomic_mode(&path, bytes, 0o600)`：**先 `canonicalize` 解析符号链接目标**（保护 GNU Stow / Nix / chezmoi 软链不被普通文件覆盖）→ 在目标真实父目录下以 `O_CREAT|O_EXCL` 创建 PID+原子序号唯一的 `.tmp` 文件并强制 `0600` 权限 → `sync_all()` 刷盘 → `rename` 原子替换 → 父目录 `sync_all()` 持久化目录项。
   - 调用方（`window_ops::save_config_base`）在保存前把 `app.config.font_size` 恢复为 `app.win.base_font_size`，确保临时 `Cmd+=`/`Cmd+-` 字号缩放不会污染持久化配置。

### 7.3 OSC 52 剪贴板安全边界

终端程序可通过 `OSC 52` 读写系统剪贴板，若无限制将成为恶意远端 SSH 会话窃取密码管理器的高危通道。Rift 的实现横跨 [config/mod.rs](../../src/config/mod.rs) 与 [lifecycle.rs](../../src/app/lifecycle.rs)：

```mermaid
flowchart LR
    subgraph LoadSave["配置加载与 Diff-Merge 原子保存"]
        Disk[("~/.config/rift/config.toml<br/>(权限 0600, 保留软链目标)")] --> Parse["parse_toml() -> TomlMap<br/>支持 BOM / \\uXXXX / 多行数组 / 点分键"]
        Parse --> Clamp["parse_toml_config()<br/>范围钳制 + 过滤 NaN/Inf + LEGACY_THEME 迁移"]
        Clamp --> Mem["App.config (内存态)<br/>+ set_osc52_policy(config.osc52)"]
        Mem --> Diff["save_config_base()<br/>还原 base_font_size -> compute_saved(existing, config)"]
        Diff -- "edits 为空" --> Noop["零写盘"]
        Diff -- "有差异" --> Merge["apply_edit() 括号深度感知替换<br/>切端点时 Remove 旧 api_key"]
        Merge --> Atomic["config::write_atomic_mode(0o600)<br/>软链解析 + fsync + rename + 父目录 fsync"]
        Atomic --> Disk
    end

    subgraph OSC52["OSC 52 剪贴板策略边界 (进程启动默认 Deny=0)"]
        Prog["终端子进程发送 OSC 52"] --> VT["VT 解析器读取全局<br/>OSC52_POLICY (AtomicU8)"]
        VT --> Pol{"Osc52Policy"}
        Pol -- "Deny (0)" --> Blk["生成 Blocked{query, oversized:false}"]
        Pol -- "WriteOnly (1, 默认)" --> OpW{"操作类型?"}
        OpW -- "Query (?)" --> BlkQ["生成 Blocked{query:true}"]
        OpW -- "Set (base64)" --> Cap{"len <= OSC52_MAX_B64<br/>(136,536 B ≈ 100KB)?"}
        Cap -- "超限" --> BlkO["生成 Blocked{oversized:true}"]
        Cap -- "合法" --> SetReq["ClipboardRequest::Set"]
        Pol -- "Allow (2)" --> OpA{"操作类型?"}
        OpA -- "Query (?)" --> QryReq["ClipboardRequest::Query"]
        OpA -- "Set" --> Cap
        SetReq --> ApplySet["window_tick: base64 解码<br/>-> secret_mask 脱敏 -> 写入系统剪贴板 + Toast"]
        QryReq --> ApplyQry["window_tick: 读剪贴板 -> base64<br/>-> 写回 \\x1b]52;c;...\\x07"]
        Blk --> Warn["osc52_warned 三元组去重<br/>每类每会话最多弹一次 Warning Toast"]
        BlkQ --> Warn
        BlkO --> Warn
    end
```

注意 `static OSC52_POLICY: AtomicU8 = AtomicU8::new(0)` 在进程启动时硬编码为最严格的 **`Deny`**，这意味着单元测试、无头模式或配置加载完成前的任何代码都不可能意外触碰系统剪贴板；只有 `main()` 加载完配置后才显式安装 `config.osc52`（默认 `WriteOnly`）。

---

## 8. 多窗口会话持久化与手写 JSON

[tools/session.rs](../../src/tools/session.rs) 负责将全部窗口的几何位置、标签页、分屏树（`PaneNode<Option<String>>`）、各窗格工作目录、最近回滚历史以及工作流任务队列（`TaskQueue`）持久化到 `~/.config/rift/session.json`（共享 `config::write_atomic_mode` 保留符号链接、`0600` 权限与双 `fsync` + 原子 `rename`）。

### 8.1 兼容旧版本的磁盘结构、CJK 宽字回滚与安全防御

- **向后兼容的 JSON 布局与 UTF-16 代理对解码**：窗口 0 直接保留旧版顶层键（`active_tab`、`timestamp`、`tabs`，外加新增的 `geometry` 与 `focused_window`），窗口 `1..N` 放在顶层 `windows` 数组中。手写 JSON 解析器完整支持 UTF-16 代理对（`\uD800..=\uDBFF` + `\uDC00..=\uDFFF`），保证含非 BMP Emoji 的标题、路径和任务队列往返零损。
- **回滚脱敏、CJK 双宽格保真与全宽恢复**：`extract_scrollback` 仅保留末尾 `MAX_SCROLLBACK_LINES = 500` 行，提取文本时 `cells_text` 跳过宽字符右半占位格 `'\0'`（杜绝 JSON 中掺入 `\u0000`），且**每一行在落盘前都必须经过 `secret_mask::redact` 脱敏**。恢复时 `text_to_row` 按 `UnicodeWidthChar::width` 为 CJK/Emoji 双宽字符写入真实右半 `'\0'` 占位格，且不将恢复行硬截断为 80 列，避免分屏与宽屏会话重启后汉字错位重叠或长行腰斩。
- **工作目录探测（`detect_working_dir`）**：
  1. 优先采用 shell 通过 OSC 7 上报的 `terminal.cwd`（经 `sanitize_cwd_string` 拒绝任何控制字符，防恶意远端输出污染）；
  2. 其次倒序扫描当前可见网格与最近 `CWD_SCROLLBACK_SCAN = 100` 行回滚，用 `extract_path_from_line` 提取提示符中最右侧的路径 token；
  3. 仍无结果则回退 `"~"`；**SSH 窗格的工作目录永远不持久化**（写 `"~"` 或 `None`）。
- **防命令注入与防栈溢出**：
  - 恢复时，窗口 0 首标签及所有新建标签（`tabs 1..N`）和分屏子树中的叶子节点，都会先经 `sanitize_existing_cwd`（拒绝控制字符 → 展开 `~` → `Path::is_dir()` 验证本地目录确实存在），再直接作为进程启动工作目录传给 `spawn`；只有当 leaf 0 无法预置目录时才走 `safe_cd_command`（`cd '<单引号转义>' 2>/dev/null\n`）。
  - 手写递归下降 `JsonParser` 显式维护递归深度计数器 `depth`，受 `MAX_LAYOUT_DEPTH = 256` 与 `MAX_JSON_DEPTH = 2 * MAX_LAYOUT_DEPTH + 16 = 528` 双重限制，损坏或恶意构造的深层嵌套 JSON 只会返回 `None` 跳过恢复，绝不会造成栈溢出或阻塞启动。

```mermaid
sequenceDiagram
    participant App as App / window_ops
    participant Sess as tools::session
    participant Disk as ~/.config/rift/session.json (0600)
    participant Main as 下次启动 main() / on_resumed

    Note over App,Disk: 保存路径 (quit / 关闭最后窗口 / 升级重启前)
    App->>App: session_windows(): 按 windows.ids() 创建序遍历所有窗口
    loop 每个窗口 ws
        App->>App: geometry_of(w): inner_position + inner_size → 逻辑像素 Geometry
        App->>Sess: snapshot(&ws.wm, queues_for_session)
        Note over Sess: SSH cwd 置空，本地 cwd 走 OSC 7 → 网格/回滚扫描<br/>extract_scrollback(500行, 跳过宽字'\\0') 逐行 secret_mask::redact
    end
    App->>Sess: save_windows(windows, focused_idx)
    Sess->>Disk: SessionFile::to_json() → config::write_atomic_mode(0o600) + fsync + rename

    Note over Disk,Main: 恢复路径 (启动加载)
    Main->>Main: load_startup_session(): restore_session || take_restore_marker()
    Main->>Sess: load_session_file() → JsonParser (depth <= 528, 含 UTF-16 代理对)
    Sess-->>Main: Some(SessionFile { windows, focused })
    Main->>Sess: initial_window_cwd(&windows[0]) → sanitize_existing_cwd
    Main->>Main: WindowManager::for_window(win=0, initial_cwd)
    Main->>App: App::new_with_session(): restore_window_ex(win0, tab0_spawned_in_cwd)
    Note over App: 窗口0恢复多标签/分屏/双宽scrollback/TaskQueue<br/>windows[1..] 存入 pending_windows，记录 first_geometry & restore_focus
    Main->>App: on_resumed(): 挂载窗口0 (校验显示器可见性 + 初始 handle_resize)
    loop 每个 ws in pending_windows
        App->>App: open_window(OpenSpec::from_session(ws))
        App->>Sess: restore_window_ex(&mut wm, ws, tab0_cwd_ok)
    end
    App->>App: focus_window(restore_focus) 还原退出前的焦点窗口
```

---

## 9. 自升级系统（GitHub Releases + SHA-256 + 原子安装）

[update/](../../src/update/mod.rs) 完整实现了 CLI（`rift upgrade`）与 GUI（`Help > Check for Updates`、命令面板 `Rift: Upgrade to Version...`、可选的每日静默检查）两套入口，底层共享同一套纯 Rust 拉取、校验与原子安装引擎。

### 9.1 GUI 升级状态机与并发控制

在 [update/ui.rs](../../src/update/ui.rs) 中，所有网络请求与磁盘安装都在独立后台线程（`rift-update-check` / `rift-upgrade`）运行，完成后向 `static INBOX: Mutex<Vec<Msg>>` 投递消息并调用 `wake::wake()`，由主线程 `about_to_wait` 中的 `update::ui::poll` 排空。为应对并发触发、网络挂起与重复点击，设计了四重同步护栏：

1. **请求合并（`FetchState`）**：同一把 `Mutex<FetchState>` 同时保护 `in_flight: bool` 和 `waiting: Vec<Purpose>`。如果后台检查尚未返回时用户又点了“选择版本”，不会重复发起 HTTP 请求，而是把 `Purpose::Pick` 合并进 `waiting` 列表，待请求返回后统一广播结果；即便线程 spawn 失败也会在同一把锁下 `finish()` 复位，永不永久卡死。
2. **每日检查节流（`check_due`）**：`config.check_updates` 默认 `false`（未要求绝不联网）。开启后在首次 `poll`（`STARTUP_CHECKED` 原子只执行一次）读取 `~/.config/rift/last-update-check`，距离上次满 `24 * 3600` 秒（或系统时钟回拨 `t > now`）才触发静默检查。
3. **代际隔离与看门狗（`INSTALL_GEN` / `INSTALL_CANCEL` / `INSTALL_DEADLINE_SECS`）**：
   - `INSTALLING: AtomicBool` 阻止同时运行两个安装任务；
   - `INSTALL_DEADLINE_SECS` 与 `install::DOWNLOAD_TIMEOUT_SECS`（均为 `30 * 60 = 1800s`）严格对齐（由编译期断言 `const _: () = assert!(...)` 保证），防止看门狗在正常慢速下载期间提前释放锁；
   - 一旦安装线程超时无响应，`poll` 先把 `INSTALL_CANCEL` 置 `true` 协作取消旧线程再释放 `INSTALLING`，且旧线程即使日后返回也会因 `gen != INSTALL_GEN` 被丢弃。

```mermaid
stateDiagram-v2
    [*] --> Idle : "STARTUP_CHECKED=false"

    state "Idle (空闲)" as Idle
    state "Fetching (rift-update-check 线程)<br/>FetchState 合并 Check/Pick 等待者" as Fetching
    state "OfferOrPicker (ConfirmModal / CommandPalette)<br/>版本对比: 升级 / 降级警告 / 重装 / 已最新" as OfferOrPicker
    state "Installing (rift-upgrade 线程)<br/>INSTALLING=true, gen=INSTALL_GEN, cancel flag" as Installing
    state "WatchdogExpired (超时 >= 1800s)<br/>cancel=true, 释放 INSTALLING" as Watchdog
    state "SavingAndRelaunch (主线程)<br/>写 .restore-after-upgrade + save_all + relaunch" as Relaunch

    Idle --> Fetching : "每日静默检查 (check_updates && check_due)<br/>或菜单 Check / ChooseVersion"
    Fetching --> Fetching : "并发 Check/Pick 请求合并入 waiting"
    Fetching --> Idle : "静默检查失败或无更新"
    Fetching --> OfferOrPicker : "Fetched(Ok) 更新 CACHE 并弹框/开面板"
    Fetching --> Idle : "交互式检查报错 (弹 Warning Notice)"

    OfferOrPicker --> Idle : "用户取消 / 选 Later"
    OfferOrPicker --> Fetching : "选 Other Versions..."
    OfferOrPicker --> Installing : "用户确认 Upgrade/Install & Restart"

    Installing --> Watchdog : "超过 INSTALL_DEADLINE_SECS (1800s) 无回音"
    Watchdog --> Idle : "允许重新发起升级 (旧 gen 结果将被忽略)"

    Installing --> Idle : "安装失败 / DevBuild 仅保留已校验包 (弹 Notice)"
    Installing --> Relaunch : "Installed(gen 匹配, Ok(installed: Some(path)))"
    Relaunch --> [*] : "relaunch 成功 -> event_loop.exit()"
    Relaunch --> Idle : "relaunch 失败 -> 删除标记并提示手动重启"
```

### 9.2 安全校验与跨平台原子替换时序

[update/install.rs](../../src/update/install.rs) 与 [update/sha256.rs](../../src/update/sha256.rs) 实现了零外部加密库依赖的安全升级管线：

- **严格输入防线与逐跳 HTTPS 重定向校验**：
  - `validate_https_url` 拒绝任何非 `https://` 或含控制字符的 URL；HTTP 客户端显式设置 `.max_redirects(0)`，由手写最多 `MAX_REDIRECTS = 5` 跳的重定向循环逐跳对 `Location` 再次执行 `validate_https_url`，既正常兼容 GitHub Releases 跳转到 `https://objects.githubusercontent.com/...`，又彻底封死 `https:// -> http://` 降级重定向攻击；
  - `validate_asset_filename` 仅允许单个 `Component::Normal`，彻底拦截 `../`、路径分隔符和 NUL 字节；
  - 临时工作目录 `work_dir()` 在 Unix 上通过 `DirBuilder::mode(0o700)` **原子创建**私有权限，无任何 `0755 -> chmod 0700` 竞态窗口。
- **强制流式 SHA-256 校验**：
  - 在 64 KiB 缓冲循环下载的同时增量喂入自研 FIPS 180-4 `Sha256::update`，并检查 `cancel` 标志及 `got == content_length` 截断校验；
  - 默认严格要求 Release 附带同名 `.sha256` 文件（解析兼容 GNU `sha256sum`、`shasum -a 256`、BSD `SHA256 (...) = ...` 和裸摘要）且摘要大小写不敏感匹配；CLI 的 `--no-verify` **仅允许跳过缺失 `.sha256` 文件的情况，摘要不匹配永远无条件拒绝安装**。
- **平台安装目标（`Target`）、防解压炸弹、冒烟自检与原子替换**：
  - 通过 `current_exe().canonicalize()` 判定运行环境：`.../X.app/Contents/MacOS/rift` → `MacBundle`；含 `target/{debug,release}` → `DevBuild`（**永不覆盖开发产物**，只保留已校验安装包并告知路径）；macOS 独立二进制 → `MacApplications (/Applications/Rift.app)`；Linux x86_64 → `LinuxExe`。
  - **macOS**：`hdiutil attach -nobrowse -readonly -noautoopen -quiet -mountpoint <work>/mnt`（由 RAII `struct Mount` 保证退出作用域必定 `detach`，失败追加 `-force`）→ `ditto` 复制到目标父目录 `.Rift.app.upgrade-<pid>-<seq>` → `xattr -dr com.apple.quarantine` 清除未签名隔离属性 → 对暂存 `Contents/MacOS/rift --version` 做替换前可执行冒烟校验 → **`libc::renamex_np(staging, target_app, RENAME_SWAP)` 单次系统调用原子交换新旧 `.app` 目录**（不支持时回退双 rename 并在第二步失败时还原旧版本）→ 删除交换出来的旧目录。
  - **Linux**：自研 ustar + GNU `L` LongLink + PAX `x`/`g` 扩展头解包器（限制总解压流上限 `MAX_UNTAR_BYTES = 256 MiB` 防 gzip 炸弹、`MAX_TAR_LONG_NAME = 64 KiB`，保留跨 PAX 头的 `long_name`，对齐计算用 `checked_next_multiple_of(512)` 防 `u64` 溢出）提取 `rift` → 同目录 `O_CREAT|O_EXCL` 创建 `0755` 暂存文件 → 校验 ELF 魔数（`\x7fELF`）并执行 `<staging> --version` 5 秒超时冒烟自检 → `std::fs::rename` 原子覆盖正在运行的可执行文件。
- **无损重启、进程组脱离与 `--config` 透传**：
  - 安装成功后，即便用户配置了 `restore_session = false`，`on_installed` 也会在 `~/.config/rift/.restore-after-upgrade` 写入当前 Unix 时间戳，调用 `window_ops::save_all(app)` 保存全量多窗口会话，再由 `install::relaunch()` 以 `.process_group(0)` 独立进程组拉起新版本（自动透传当前会话的 `--config <PATH>` 参数）并 `event_loop.exit()`。
  - 新进程启动时 `load_startup_session` 调用 `take_restore_marker()`：校验时间戳在 **600 秒**内有效并立刻删除文件（一次性消费），确保跨升级重启始终无损恢复工作区。

```mermaid
sequenceDiagram
    participant UI as UI 主线程 (update::ui)
    participant W as 后台线程 (rift-upgrade)
    participant GH as GitHub Releases (HTTPS)
    participant FS as 文件系统 / OS 工具
    participant NewProc as 新版 Rift 进程

    UI->>W: spawn upgrade_with_cancel(release, target, cancel)
    W->>W: select_asset() + validate_asset_filename() + validate_https_url()
    W->>GH: GET pkg.sha256 (max_redirects=0, <=5跳逐跳校验HTTPS, <=64KB)
    GH-->>W: expected hex digest
    W->>FS: work_dir() (原子 0700)
    W->>GH: GET pkg (逐跳校验HTTPS, 流式 64KB chunk, 1800s timeout)
    loop 每个 chunk
        W->>W: 检查 cancel 标志 → Sha256::update → 写盘 → Progress::Bytes
    end
    W->>W: 校验 got == content_length & verify(actual, expected)
    alt macOS (MacBundle / MacApplications)
        W->>FS: hdiutil attach -readonly -nobrowse (RAII Mount)
        W->>FS: ditto Rift.app → parent/.Rift.app.upgrade-pid-seq
        W->>FS: xattr -dr com.apple.quarantine & --version 冒烟自检
        W->>FS: renamex_np(staging, target_app, RENAME_SWAP)
        W->>FS: Drop Mount (hdiutil detach) & 删除旧包/work_dir
    else Linux (LinuxExe)
        W->>FS: extract_from_tar_gz() (<=256MiB, ustar/PAX/GNU LongLink)
        W->>FS: O_CREAT|O_EXCL(0755) 暂存 → 验 ELF + --version 自检 → rename
    end
    W->>UI: post(Msg::Installed(gen, Ok(Outcome))) + wake::wake()
    UI->>UI: 校验 gen == INSTALL_GEN
    opt !config.restore_session
        UI->>FS: 写入 .restore-after-upgrade (unix_now)
    end
    UI->>FS: window_ops::save_all(app) (config + session.json)
    UI->>NewProc: install::relaunch() (process_group(0) + 透传 --config)
    UI->>UI: event_loop.exit()
    NewProc->>FS: take_restore_marker() (<600s 有效并删除) → 恢复完整多窗口会话
```

---

## 10. 平台适配层（macOS Cocoa & 无僵尸进程派生）

### 10.1 macOS 原生透明与 Dock 角标（[platform/macos.rs](../../src/platform/macos.rs)）

- **窗口透明度（`apply_transparency`）**：通过 `winit::raw_window_handle::RawWindowHandle::AppKit` 拿到 `ns_view`，发送 ObjC 消息 `[ns_view window]` 获取 `NSWindow`。将配置值钳制在 `[0.3, 1.0]`：`>= 0.99` 时恢复 `alphaValue = 1.0` 与 `opaque = YES`；否则设置 `alphaValue = clamped`、`opaque = NO` 并将窗口 `backgroundColor` 设为全透明 `NSColor`。
  - **关键避坑**：注释明确警示**绝不可**往 `NSWindow.contentView` 添加铺满窗口的 `NSVisualEffectView` 子视图——在 winit 中 `contentView` 就是承载 `wgpu` `CAMetalLayer` / `softbuffer` 图层的 `WinitView`，添加任何子视图都会合成在终端图层**前方**，把整个终端糊成一片白雾！
- **Dock 图标徽章（`set_dock_badge`）**：供 Agent Mission Control 在有代理等待人工审批时更新 macOS Dock 红点计数（`count == 0` 传 `nil` 清除；否则分配 `NSString` 后立即 `release` 防 ObjC 引用泄漏）。

### 10.2 无僵尸派生与进程组彻底清理（[platform/spawn.rs](../../src/platform/spawn.rs)）

- **`spawn_reaped`**：Rust 标准库的 `Command::spawn()` 返回的 `Child` 在 drop 时**不会**自动 `wait()`，如果桌面通知（`osascript`/`notify-send`）或点击 URL（`open`/`xdg-open`）每次都 fire-and-forget 丢弃 `Child`，长期运行的终端会话会在内核进程表里堆积数百个 `<defunct>` 僵尸进程。`spawn_reaped` 在成功派生后起一个短命的 `cmd-reaper` 分离线程阻塞等待子进程退出并立刻回收，既不阻塞 UI 线程又不留僵尸。
- **`kill_group(child, grace)`**：面向以 `.process_group(0)`（使 `pgid == pid`）启动的子进程（如 git 检查点、异步工具命令）。先向整个进程组发 `SIGHUP`（若组不存在则返回 `ESRCH`，降级对单 `pid` 发 `SIGHUP`），在 `grace` 宽限期内以 10 ms 步长同时轮询：1) `child.try_wait()` 回收 leader 僵尸；2) `libc::killpg(pgid, 0)` 探测进程组是否彻底清空（`ESRCH`）。宽限期满后，只要 leader 或任意忽略 `SIGHUP` 的孙进程（如 git hook、shell wrapper）仍存活，立刻升级 `killpg(pgid, SIGKILL)` 彻底收尾，避免孙进程一直占着 stdout 管道导致调用方永久卡死。

---

## 11. 关键不变量与易错点

1. **`app.win` 交换守恒**：任何调用 `app.activate(other_id)` 的代码必须像 `with_window` / `each_window` 一样在返回前切回原活动窗口（`back`），否则外层继续访问 `app.win` 会悄无声息地改写错误的窗口。
2. **`WindowState` 字段 Drop 顺序不可打乱**：[app/mod.rs](../../src/app/mod.rs) 末尾的 `gpu_pipeline`、`surface` 必须始终声明在 `context`、`window` 之前，确保图形表面先于底层窗口销毁。
3. **关闭窗口必须走 `close_queue` + `flush_closes`**：切勿在事件回调深处直接 `remove_window` 或 `drop(WindowState)`；且在多窗口 `ConfirmAction::Quit` 确认时，必须在关掉任何窗口之前调用 `save_all(app)`，再将全部窗口以 `save_if_last = false` 入队。
4. **临时缩放不能污染配置**：`WindowState::active_font_size` 与 `base_font_size` 严格分离，任何保存配置的路径必须通过 `window_ops::save_config_base` 写回 `base_font_size`。
5. **键盘 `Ctrl+Shift+*` 永不当作 program chord**：在 Linux/Windows 上 `Ctrl+Shift+*` 是 Rift 的保留命名空间；若误将其放行给传统终端编码，会被退化成 `Ctrl+*`（例如 `Ctrl+Shift+D` 变成 `^D` EOF 直接关闭用户 shell）。
6. **高优先级覆盖层绝不泄漏任何输入通道**：新增覆盖层必须在 `OverlayId`、`active_blocking`/`active_modal`、`try_intercept`、`handle_mouse_input`/`move`/`wheel`、`ime::commit_text` 以及 `lifecycle::has_dynamic_ui`、`ui_bypasses_sync_hold` 同步登记，否则会出现按键穿透到 PTY、滚轮穿透、IME 写进 shell 或 GPU 零上传快路径跳过绘制的隐蔽 bug。
7. **焦点切换清理与修饰键复位**：每次切标签（`tabs::activate_tab`）、切分屏（`panes::focus_pane_idx`）、内联输入框失焦（`clear_ime_if_target_lost`）或窗口失焦（`WindowEvent::Focused(false)`）都必须联动：发送 DECSET 1004 焦点报告（如适用）、清除选区、重置 `mouse_tracker` 与窗口 `modifiers`、取消所有拖拽、清空 `ime_preedit` 并同步 CWD/PID 到工具面板。
8. **OSC 52 默认最严 + 软链安全 `fsync` 原子写盘与脱敏**：`OSC52_POLICY` 编译期初值固定为 `Deny(0)`；`config.toml` 与 `session.json` 写盘均经 `config::write_atomic_mode` 保留符号链接目标、强制 `0600` 权限与 `sync_all()`；`session.json` 的回滚行必须经 `secret_mask::redact`；切换 `[llm]` 端点时必须移除旧端点的磁盘 `api_key`。
9. **GPU 表面状态区分与遮挡零空转**：`redraw` 中 `PresentOutcome::Reconfigured` 置 `mark_ui_dirty()` 并立即请求重绘；`PresentOutcome::Unavailable` 与 `WindowEvent::Occluded(true)` 必须退避/停帧，杜绝遮挡态 100% CPU 空转。
10. **自升级看门狗、逐跳 HTTPS 与替换前自检**：`update::ui::INSTALL_DEADLINE_SECS` 必须 `>= install::DOWNLOAD_TIMEOUT_SECS`（有编译期断言保护），且任何升级下载必须逐跳校验 `https://`、单段文件名、流式 SHA-256、解压字节上限与替换前 `--version` 冒烟自检。

---

## 12. 扩展指南

### 12.1 新增一个可自定义快捷键 `Action`

1. **声明枚举与默认键位**：在 [src/app/keymap.rs](../../src/app/keymap.rs) 的 `actions! { ... }` 宏表中添加一行（或在 `ExtendedAction` / `EXTENDED_ACTIONS` 中添加），指定 `name`（对应 `[keybindings]` 键名）、描述、`Guard::Essential` 或 `Guard::Passthrough`、macOS 与非 macOS 默认和弦。
   - 注意：非 macOS 默认绑定不得抢占纯 `Ctrl+<letter>` / `Alt+<letter>` / `Ctrl+Space`，否则单测 `linux_defaults_leave_readline_chords_alone` 与 `no_duplicate_default_chords_per_platform` 会立即报错。
2. **接入执行分发**：在 [src/app/shortcuts.rs](../../src/app/shortcuts.rs) 的 `run_action`（或 `run_extended_action`）中补全该变体的匹配分支；若希望抑制按住自动连发，依赖 `run_action` 顶部的 `event.repeat` 守卫即可（仅缩放与特效强度允许 repeat）。
3. **可选接入菜单栏与文档**：若该动作同时出现在系统菜单，需在 `ui::MenuAction` 与 `AppMenuBar::with_keymap` 中绑定显示标签（调用 `keymap.label_for(Action::...)`），并在 `shortcuts::handle_menu_action` 中实现逻辑，`run_action` 直接委托过去即可。

### 12.2 新增一个覆盖层面板（`FullOverlay` 或 `BlockingModal`）

1. **挂载状态**：在 `WindowState`（单窗口独立）或 `App`（进程全局，随 `app.is_focused_window()` 显示）添加面板结构体字段，并在 `WindowState::new` / `App::new_with_session` 初始化。
2. **注册统一覆盖层栈（[src/app/overlays.rs](../../src/app/overlays.rs)）**：
   - 在 `OverlayId` 枚举添加变体并确认 `OverlayId::layer()` 返回正确层级；
   - 在 `active_blocking` 或 `active_modal` 的对应优先级位置添加可见性判断；
   - 在 `close_active_modals` 中将其隐藏，若有后台异步线程务必调用 `.cancel()`；
   - 在 `modal_panel_rect_for`（或 `is_outside_modal`）补充精准面板矩形，以便点击背景关闭；
   - 在 `try_intercept`、`handle_mouse_input`、`handle_mouse_move`、`handle_mouse_wheel` 接入对应处理器。
3. **接入 IME（若面板包含文本输入）**：
   - 在 [src/app/ime.rs](../../src/app/ime.rs) 的 `commit_text` 中把提交文本写入面板输入框；
   - 在 [src/app/lifecycle.rs](../../src/app/lifecycle.rs) 的 `ime_owned_by_ui` 判断中包含该面板，并在 `paint_frame_into_buffer` 绘制面板后调用 `ime::set_cursor_area` 上报输入光标矩形；
   - 面板关闭时调用 `overlays::clear_ime(app)`。
4. **接入渲染与异步轮询（[src/app/lifecycle.rs](../../src/app/lifecycle.rs)）**：
   - 在 `paint_frame_into_buffer` 的对应 Z-Order 位置绘制面板（注意 `any_modal_open(app)` 已被 `has_dynamic_ui` 与 `ui_bypasses_sync_hold` 自动感知）；
   - 若面板有异步刷新任务，在 `poll_async_panels` 中轮询其 `poll_async()` 与 `is_loading()`，后台线程完成时调用 `wake::wake()`。

### 12.3 新增一个持久化配置字段

1. **定义字段与默认值**：在 [src/config/mod.rs](../../src/config/mod.rs) 的 `Config` 结构体中添加字段，并在 `Config::default()` 给出安全默认值；如有数值范围限制，导出 `*_RANGE` 常量。
2. **解析与钳制**：在 [src/config/toml.rs](../../src/config/toml.rs) 的 `parse_toml_config` 中通过 `get_str`/`get_int`/`get_float`/`get_str_list` 读取目标 section 的键，做好合法性校验与非有限浮点过滤。
3. **Diff-Merge 持久化**：若该字段可由 UI（如 Preferences 或菜单切换）修改并保存，在 [src/config/toml.rs](../../src/config/toml.rs) 的 `managed_edits` 中新增一条 `push(section, key, differs, literal)`；若兼容旧顶层或历史 section，同步补充到 `fallback_sections`。
4. **运行时同步**：若配置影响所有打开的窗口（如主题、字体、滚动条行数、光标闪烁、透明度），在 [src/app/overlays.rs](../../src/app/overlays.rs) 的 `apply_prefs_change` 中遍历 `app.all_window_states_mut()` 同步生效，并通过 `window_ops::save_config_base(app)` 落盘。
