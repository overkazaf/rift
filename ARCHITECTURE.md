# Rift 核心架构

> Rift 是一个用 Rust 编写的终端模拟器（单 crate，约 13 万行，v0.5.0），在经典
> “PTY → VT 解析 → 网格 → 渲染” 主干之上，叠加了 AI 助手、AI 编码代理监管
> （Mission Control）、变更审查、工作流编排、内置 MCP 服务器、SSH、内嵌浏览器
> 以及 30+ 开发者工具。本文以架构图为主，概述各子系统的职责与协作方式。

---

## 0. 全景架构图

![Rift 核心架构全景图](docs/architecture/rift-architecture.png)

> 交互版：[docs/architecture/rift-architecture.html](docs/architecture/rift-architecture.html)
> （单文件 HTML + 内联 SVG，按 [Cocoon-AI architecture-diagram](https://github.com/Cocoon-AI/architecture-diagram-generator)
> skill 的设计规范生成，浏览器直接打开，右上角 `⋯` 可导出 PNG / PDF）。
>
> 配色语义：青色 = UI/渲染 · 绿色 = 核心/功能模块 · 玫红 = 安全边界 · 紫色 = 持久化 ·
> 琥珀 = 外部服务 · 橙色 = 跨线程通道 · 灰色 = 外部参与者。

下面各节用 Mermaid 图逐层展开。

---

## 1. 分层总览

```mermaid
flowchart TD
    subgraph Entry["入口 main.rs"]
        CLI["CLI 分发<br/>mcp / agent-event / upgrade / --screenshot"]
        GUI["GUI 启动<br/>winit EventLoop"]
    end

    subgraph AppLayer["应用层 app/"]
        App["App (ApplicationHandler)<br/>全局状态 + 事件循环钩子"]
        WinState["WindowState × N<br/>每个 OS 窗口一份"]
        Shortcuts["输入分层 shortcuts / keymap / mouse / ime"]
    end

    subgraph Features["功能子系统"]
        AI["ai/<br/>Chat · Inline · Hub · Local 路由"]
        Agents["agents/<br/>Mission Control · Autopilot"]
        Review["review/<br/>检查点 · 每轮 diff"]
        Workflow["workflow/<br/>Best-of-N · 写+审 · 修测试 · 队列"]
        MCP["mcp/<br/>内置 MCP 服务器"]
        Tools["tools/<br/>30+ 工具: 搜索 · HUD · TimeWarp · Exec Preview ..."]
        Net["network/<br/>SSH · 浏览器 · WebView"]
        UIKit["ui/ · blocks_ui/<br/>标签栏 · 弹窗 · UI Kit · 命令块"]
    end

    subgraph Core["终端核心"]
        WM["window/<br/>WindowManager · Tab · PaneNode 树 · Pane"]
        Term["terminal/<br/>VT 状态机 · Grid · 回滚 · 重排 · 语义标记"]
        PTY["pty.rs / ssh<br/>PtyKind: Local · Ssh · Inert"]
        Input["input.rs<br/>xterm / kitty 键盘编码"]
    end

    subgraph Render["渲染 renderer/ · effects/"]
        CPU["CPU 渲染 (softbuffer)<br/>字体 · 字形图集 · rustybuzz 整形"]
        GPU["GPU 渲染 (wgpu, 默认特性)<br/>实例化文本 + UI 层 + WGSL 特效"]
    end

    subgraph Infra["基础设施"]
        Config["config/<br/>手写 TOML 解析"]
        Wake["wake.rs<br/>跨线程唤醒"]
        Platform["platform/<br/>macOS / spawn"]
        Update["update/<br/>GitHub Releases 自升级"]
        Plugin["plugin/<br/>WASM 插件 (可选)"]
        Shell["shell_integration/<br/>zsh/bash/fish OSC 133/7"]
    end

    CLI --> MCP
    CLI --> Agents
    CLI --> Update
    GUI --> App
    App --> WinState --> WM
    App --> Shortcuts --> Input --> PTY
    App --> Features
    WM --> Term
    WM --> PTY
    Term --> Render
    UIKit --> Render
    Features --> WM
    PTY -. 后台线程 .-> Wake -.-> App
    Config --> App
    Shell --> PTY
```

**设计基调**

- **单 UI 线程 + 后台线程**：所有 `App` 状态只在 winit 主线程上被修改；PTY 读写、SSH、AI 请求、git、MCP socket 均在后台线程，结果经 channel 回传并调用 `wake::wake()` 唤醒事件循环，空闲时零轮询。
- **纯函数状态机 + 薄胶水层**：agents / workflow / review / mcp / ai::inline 的核心逻辑都是不依赖窗口、显式传入 `Instant` 的纯状态机，可用合成时间线单测；`runtime.rs` / `host.rs` / `console.rs` 等才接触 `App`。
- **极少依赖**：无 `serde`、无 `clap`，TOML / JSON / SHA-256 均手写。
- **编译特性**：`gpu`（默认，wgpu）、`webview`（wry 内嵌浏览器）、`plugins`（wasmtime）。

---

## 2. 进程入口与运行模式

```mermaid
flowchart LR
    Start(["rift 二进制"]) --> A{"argv[1]"}
    A -- "mcp" --> M["mcp::bridge::run<br/>stdio ⇄ Unix socket"]
    A -- "agent-event" --> E["agents::cli::run<br/>代理 hook 上报状态"]
    A -- "upgrade" --> U["update::cli::run<br/>下载 + SHA-256 校验"]
    A -- "--screenshot" --> S["screenshot::run<br/>无窗口离屏渲染营销截图"]
    A -- "其他 / 无参" --> G["GUI 模式"]
    G --> G1["load_config + 字体回退预热"]
    G1 --> G2["build_renderer"]
    G2 --> G3["EventLoop + wake::init"]
    G3 --> G4["加载会话 / WindowManager"]
    G4 --> G5["ai::local::discovery 后台探测本地模型"]
    G5 --> G6["App::new_with_session → run_app"]
```

`rift mcp` 与 `rift agent-event` 都是**瘦客户端**：它们不打开窗口，只通过 Unix socket 与正在运行的 Rift GUI 实例通信。

---

## 3. 核心对象模型

```mermaid
classDiagram
    class App {
        config: Config
        keymap: Keymap
        llm: LlmManager
        mcp: mcp::host::UiState
        review: Review
        agents: AgentRegistry
        agents_rt: Runtime
        workflows: Workflows
        win: WindowState
        parked: HashMap~WinId, WindowState~
        windows: WindowRegistry
    }
    class WindowState {
        id: WinId
        wm: WindowManager
        renderer: Renderer
        chat: ChatUi
        webview: Option~WebViewPane~
        overlays: search, palette, hud, timewarp
        confirm: ConfirmModal
    }
    class WindowManager {
        tabs: Vec~Tab~
        active_tab: usize
        rr_next: 轮询输出起点
    }
    class Tab {
        root: PaneTree
        active: usize
        zoomed: bool
    }
    class PaneNode {
        <<enum>>
        Leaf(Pane)
        Split(dir, ratio, a, b)
    }
    class Pane {
        id: usize 稳定 pane_uid
        terminal: Terminal
        pty: PtyKind
        vt_parser: vte::Parser
        recorder: Option~Recorder~
        act: PaneActivity
    }
    class Terminal {
        grid / alt_grid: Grid
        scrollback: VecDeque
        cursor, attrs, modes
        blocks: OSC 133
        images
    }
    class PtyKind {
        <<enum>>
        Local(Pty)
        Ssh(SshPty)
        Inert
    }
    class Renderer {
        cpu_buffer: 行哈希脏区
        gpu_pipeline: 可选
    }

    App "1" --> "1" WindowState : 活动窗口
    App "1" --> "*" WindowState : 停放窗口
    WindowState --> WindowManager
    WindowState --> Renderer
    WindowManager "1" --> "*" Tab
    Tab --> PaneNode
    PaneNode --> Pane
    Pane --> Terminal
    Pane --> PtyKind
```

- 多窗口：只有一个 `WindowState` 处于“活动”位置（`app.win`），其余停放在 `parked` 中，切换焦点时交换。
- `Pane::id` 是跨标签页稳定的 `pane_uid`，Agents / Review / Workflow 全部以它为键，而非标签/叶子索引。

---

## 4. 线程模型与数据通路（输出 + 输入）

```mermaid
flowchart LR
    subgraph Child["子进程"]
        Sh["shell / agent CLI"]
    end

    subgraph BG["后台线程"]
        R["pty-reader<br/>poll(master, shutdown pipe)<br/>每次 ≤64KB"]
        W["pty-writer<br/>顺序写 master"]
        SSHT["ssh 线程 (russh + tokio)"]
    end

    subgraph UI["UI 主线程 (winit)"]
        AW["about_to_wait<br/>按时间预算解析"]
        VT["vte::Parser → Terminal<br/>(fastpath 加速)"]
        Grid["Grid + scrollback"]
        RD["Renderer<br/>CPU / GPU"]
        KB["KeyEvent → shortcuts 分层"]
        ENC["input.rs 编码<br/>xterm / kitty"]
    end

    Sh -- "PTY master" --> R
    R -- "有界 channel<br/>(~4MB/pane 背压)" --> AW
    SSHT -- channel --> AW
    R -. "wake()" .-> AW
    AW --> VT --> Grid --> RD --> Screen[["窗口"]]
    KB --> ENC -- "无界队列<br/>(>4MB 丢弃+Toast)" --> W --> Sh
    ENC --> SSHT
```

关键点（见 `pty.rs` 文档注释）：

- **输出背压**：UI 线程跟不上时有界 channel 填满 → reader 阻塞 → 内核 tty 缓冲满 → 子进程 `write()` 阻塞，`yes` / `cat big.log` 也不会撑爆内存。
- **输入永不阻塞 UI**：写入交给独立 `pty-writer` 线程，避免“主线程写阻塞 ↔ 输出无人消费”的死锁。
- **解析预算**：`process_output` 超出时间预算时把剩余字节留在 `carry`，并标记 `backlog`，事件循环立即回来继续，而渲染由 `PTY_FRAME_INTERVAL` 独立节流。

---

## 5. 事件循环（about_to_wait）

```mermaid
flowchart TD
    Start(["about_to_wait"]) --> Close["window_ops::flush_closes"]
    Close --> Menu["菜单事件 (muda)"]
    Menu --> Poll1["mcp::host::poll<br/>处理 MCP Job / 审批"]
    Poll1 --> Poll2["update::ui::poll"]
    Poll2 --> Poll3["review::poll<br/>git 后台结果"]
    Poll3 --> Poll4["workflow::poll"]
    Poll4 --> Consent["ai::consent::maybe_prompt"]
    Consent --> Poll5["agents::runtime::poll<br/>状态推导 · 事件分发"]
    Poll5 --> PerWin["活动窗口: 浏览器事件 · SSH 连接/主机密钥 · 工具面板"]
    PerWin --> PTYs["各 Pane 读取 PTY 输出并解析"]
    PTYs --> Redraw{"有变化?"}
    Redraw -- 是 --> Req["request_redraw"]
    Redraw -- 否 --> Sleep["ControlFlow::WaitUntil(wake_at)<br/>或无限等待直到 wake()"]
    Req --> Sleep
```

---

## 6. 键盘输入分层

```mermaid
flowchart TD
    K["winit KeyEvent"] --> L1{"1. 覆盖层拦截<br/>BlockingModal > FullOverlay > ..."}
    L1 -- 消费 --> Done(["结束"])
    L1 -- 透传 --> L2{"2. Rift 快捷键<br/>keymap.rs (可配置)"}
    L2 -- 命中 --> Done
    L2 -- 未命中 --> L3{"AI Inline / 自动补全<br/># 自然语言 · Tab 接受修复"}
    L3 -- 消费 --> Done
    L3 --> L5{"5. Shift+PgUp/PgDn<br/>回滚翻页"}
    L5 -- 消费 --> Done
    L5 --> L6{"Enter 且命令危险?<br/>tools::exec_preview"}
    L6 -- 是 --> Prev["预览弹窗<br/>确认后才发送回车"]
    L6 -- 否 --> L7["7. 编码并写入活动 Pane<br/>(或广播到所有 Pane)"]
```

---

## 7. 渲染管线

```mermaid
flowchart LR
    subgraph Shared["共享"]
        Cells["renderer/cells.rs<br/>颜色 · 光标 · 装饰 · 连字分组"]
        Font["font.rs + shape.rs<br/>fontdue 光栅化 · rustybuzz 整形 · 回退字体"]
        Atlas["atlas.rs 字形图集"]
    end

    Term["Terminal 可见行<br/>(blocks_ui::view 折叠)"] --> Cells
    Cells --> Font --> Atlas

    subgraph GPUPath["GPU 路径 (wgpu)"]
        T1["① 终端层<br/>实例化绘制, 仅上传变更行"]
        T2["② UI 层<br/>CPU 帧缓冲按行 diff 上传"]
        T3["③ 合成 + WGSL 特效<br/>CRT · Glitch · Neon · Matrix · Amber · Hologram"]
        T1 --> T3
        T2 --> T3
    end

    subgraph CPUPath["CPU 路径 (softbuffer)"]
        C1["行哈希脏区跟踪的后备缓冲"]
        C2["叠加层: 标签栏 · 边框 · 弹窗 · blocks_ui"]
        C3["CPU 特效 (CRT/Amber/Hologram)"]
        C1 --> C2 --> C3
    end

    Atlas --> T1
    Atlas --> C1
    Overlays["ui/ · ai::chat · HUD · 面板"] --> T2
    Overlays --> C2
    T3 --> Present[["present"]]
    C3 --> Present
```

两条路径共享同一套单元格解析逻辑，且使用相同的 gamma 空间混合，结果在舍入误差内一致；`--screenshot` 无头模式直接复用 CPU 路径。

---

## 8. AI 子系统

```mermaid
flowchart TD
    subgraph Callers["调用方"]
        Ctx["右键菜单 / 块工具栏"]
        CmdK["Cmd+K 询问"]
        Pal["命令面板 ?"]
        Fix["失败命令自动修复"]
        NL["# 自然语言 → 命令"]
    end

    Callers --> Hub["ai::hub::ask(AskRequest)<br/>唯一入口"]
    Hub --> Chat["ai::chat 停靠侧栏<br/>session · stream · markdown · composer"]
    Fix --> Inline["ai::inline<br/>context / fix / nl 纯函数"]
    NL --> Inline
    CmdK --> Inline
    Inline --> Hub

    Chat --> Route["ai::local::routing<br/>按功能选择模型"]
    Inline --> Route
    Route --> Backend["ai::backend<br/>SSE / NDJSON 流式 (ureq)"]
    Backend --> Cloud[("云端 LLM")]
    Backend --> Local[("本地: Ollama · LM Studio<br/>llama.cpp · Jan · vLLM")]
    Disc["ai::local::discovery<br/>后台探测 loopback"] --> Route
    Usage["ai::local::usage<br/>隐私账本: 外发字节计数"] -.-> Backend
    Consent["ai::consent 云端同意"] -.-> Backend
    Mask["tools::secret_mask 脱敏"] -.-> Backend
    Extra["observer · advisor · autocomplete<br/>profile · knowledge"] --> Hub
```

---

## 9. AI 代理监管：Agents · Review · Workflow · MCP

这四个模块构成 Rift 的“代理操作台”，它们共享 `AgentRegistry` 与 `AgentEvent`。

```mermaid
flowchart TD
    subgraph Signals["状态信号来源"]
        S1["检测 detect.rs<br/>OSC 633 / 前台进程 / 窗口标题"]
        S2["OSC 9 / OSC 777 通知"]
        S3["rift agent-event hook<br/>(经 MCP socket)"]
        S4["输出活跃度 PaneActivity"]
        S5["屏幕审批提示模式<br/>APPROVAL_PATTERNS"]
    end

    Signals --> Reg["AgentRegistry (agents/state.rs)<br/>AgentSession 按 pane_uid"]
    Reg -- "drain_events()<br/>TurnStarted · NeedsUser · TurnFinished · Exited" --> RT["agents::runtime::poll"]

    RT --> Dock["Mission Control 停靠栏<br/>control · console · dock · metrics"]
    RT --> AP["Autopilot<br/>policy.toml 规则 + 安全引擎下限<br/>可取消倒计时"]
    RT --> Rev["review::on_turn_event"]
    RT --> WF["workflow::poll"]

    Rev --> Ckpt["git tree 对象检查点<br/>(临时 index, 不碰用户状态)"]
    Ckpt --> Diff["每轮 diff · 接受 / 回滚 / 问 AI"]

    WF --> BO["bestof: N 个 worktree 候选对比"]
    WF --> RL["review_loop: 写者 → diff → 审者"]
    WF --> FT["fixtests: 跑测试 → 回传失败"]
    WF --> Q["queue: 任务队列 3 秒倒计时"]
    WF -- "deliver.rs 投递 prompt" --> Panes["代理所在 Pane"]

    Dock -- "send_verified 按键回答" --> Panes
    AP -- "自动回答审批" --> Panes
    AP -- "mcp_decision" --> MCPA["MCP run_command 审批"]
    Notify["notify.rs 桌面通知 / Dock 徽章"] --- Dock
    Launch["launch.rs 新建代理 · worktree · 网格布局"] --> Panes
```

支持 14 种内置代理（Claude Code、Codex、Gemini、Antigravity `agy`、pi、opencode、Aider、Cursor、Goose、Amp、Droid、Kiro、Copilot、Qwen），并可通过 `[agents.custom.<slug>]` 注册自定义代理（`agents/custom.rs`），二者编译为同一个 `AgentSpec`。

### 9.1 一次代理“轮次”的时序

```mermaid
sequenceDiagram
    participant U as 用户
    participant P as Pane (代理 CLI)
    participant R as AgentRegistry
    participant RV as Review
    participant D as Mission Control
    participant A as Autopilot

    U->>P: 提交 prompt
    P-->>R: 输出开始 / hook "working"
    R->>RV: TurnStarted(pane_uid, cwd, git_root)
    RV->>RV: 快照工作树 (git tree)
    P-->>R: 屏幕出现审批提示
    R->>D: NeedsUser (卡片高亮)
    R->>A: 依策略评估
    alt 策略允许
        A->>A: 倒计时 (Esc 可取消)
        A->>P: 重新校验屏幕后发送按键
    else 需人工
        U->>D: 在 Dock 中回答
        D->>P: 发送按键
    end
    P-->>R: 输出静默 / hook "done"
    R->>RV: TurnFinished
    RV->>RV: 再次快照并 diff → 摘要 chip
    RV-->>U: 审查覆盖层: 接受 / 回滚
```

### 9.2 内置 MCP 服务器

```mermaid
sequenceDiagram
    participant Ag as 外部代理 (Claude Code 等)
    participant B as rift mcp (bridge)
    participant S as server 线程 (Unix socket 0600, 校验 UID)
    participant H as UI 线程 mcp::host
    participant User as 用户

    Ag->>B: JSON-RPC 2.0 (stdio)
    B->>S: 按行转发
    S->>S: protocol 解析 · 限流
    alt 只读工具 (读屏幕 / 块 / 状态)
        S->>H: Job 入队 + wake()
        H-->>S: 结果 (secret_mask 脱敏 + 截断)
    else run_command
        S->>H: Job 入队
        H->>H: approval 状态机 / Autopilot 决策
        H->>User: 审批弹窗
        User-->>H: 允许 / 拒绝
        H-->>S: 结果经 channel 回传
    end
    S-->>B: 响应
    B-->>Ag: stdout
```

---

## 10. 模块规模一览

| 模块 | 行数 (约) | 职责 |
|---|---:|---|
| `tools/` | 23.0k | 30+ 内置工具：搜索、HUD、TimeWarp、Exec Preview、会话、Git/Docker 面板、教程播放器、录制等 |
| `agents/` | 18.5k | Mission Control、状态推导、审批解析、Autopilot 策略 |
| `ai/` | 13.2k | LLM 管理、聊天侧栏、Inline AI、本地模型路由、隐私账本 |
| `app/` | 11.1k | `App` 与事件循环、窗口/标签/分屏操作、键鼠/IME、快捷键 |
| `renderer/` | 10.4k | 字体、整形、图集、CPU 与 wgpu 渲染管线 |
| `ui/` | 7.9k | 标签栏、菜单、偏好设置、确认弹窗、UI Kit |
| `workflow/` | 7.5k | Best-of-N、写+审、修测试、任务队列 |
| `terminal/` | 7.0k | VT 解析、Grid、回滚、重排、图片、语义标记 |
| `window/` | 4.6k | WindowManager、Tab 分屏树、Pane、选区 |
| `mcp/` | 3.7k | 内置 MCP 服务器与审批 |
| `network/` | 3.5k | SSH (russh)、内嵌浏览器 / WebView |
| `review/` | 3.2k | git 检查点与每轮变更审查 |
| `screenshot/` | 2.9k | 无头截图渲染 |
| `audit/` | 2.8k | 仅测试：对抗性审查测试集 |
| `config/` · `update/` | 4.7k | TOML 配置、自升级 |
| `blocks_ui/` | 1.7k | Warp 风格命令块 UI |
| `input.rs` · `pty.rs` | 2.4k | 键盘编码、本地 PTY |

---

## 11. 配置与持久化

```mermaid
flowchart LR
    subgraph Disk["~/.config/rift/"]
        C["config.toml<br/>主题 · 字体 · [llm] · [mcp] · [keybindings] · [agents.custom]"]
        WFT["workflows.toml 工作流模板"]
        POL["policy.toml Autopilot 策略"]
        SES["session.json 多窗口会话"]
    end
    Repo[".rift/policy.toml<br/>仓库策略 (需 SHA-256 信任)"]
    C --> Cfg["config::toml (手写解析)"]
    WFT --> WFm["workflow::template"]
    POL --> APm["agents::autopilot::Host"]
    Repo --> APm
    SES <--> Sess["tools::session (手写 JSON)"]
```
