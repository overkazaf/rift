# 05 · AI 代理监管：Mission Control 与 Autopilot（`src/agents/`）

> 本文是 [ARCHITECTURE.md](../../ARCHITECTURE.md) 第 9 节“AI 代理监管”的深度展开。文中所有结构、常量、状态迁移与安全边界均直接取自源码，文件链接相对 `docs/architecture/`。

![Rift AI 代理操作台](./rift-agents.png)

**一句话总结**：`src/agents/` 是 Rift 的多代理监管操作台（Mission Control）与策略驱动自动审批引擎（Autopilot）。它通过**数据驱动的 `AgentSpec` 统一模型**支持 14 种内置编码代理与任意 `[agents.custom.<slug>]` 自定义代理；在无侵入前提下融合 **OSC 633 命令文本、PTY 前台进程探测、窗口标题、OSC 9/777 通知、`rift agent-event` Hook 与屏幕尾部启发式扫描**六路信号，驱动不依赖窗口且显式传入 `Instant` 的纯函数状态机 [`Machine`](../../src/agents/state.rs#L283)；对外以稳定的 `pane_uid` 暴露会话与“轮次（Turn）”事件，供 `review`（每轮 git 检查点）、`workflow`（Best-of-N / 写+审 / 修测试 / 任务队列）及桌面通知消费；对内把审批卡片、命令风险异步扫描、键盘/鼠标控制台与**带有 `Severity::Critical` 硬下限、49 条保护路径、仓库策略 SHA-256 信任链和 1500 ms 可取消倒计时**的 Autopilot 引擎全部解耦为“纯核心 + 薄胶水”，在单 UI 线程上实现零阻塞监管与可回放单测。

---

## 0. 模块地图

| 文件 | 核心职责 | 行数 |
|---|---|---:|
| [mod.rs](../../src/agents/mod.rs) | 公共稳定 API：`AgentKind`（14 内置 + `Custom(u16)`）、`AgentState`、`DetectSource`、`AgentSession`、`AgentEvent`、`AgentsConfig` | 414 |
| [spec.rs](../../src/agents/spec.rs) | 数据驱动代理规范 `AgentSpec`、`BUILTINS`（14 条静态表）、`DeliveryHint`（含动态 flag 驻留池）、`ExitSequence`、`ApprovalRule` | 627 |
| [custom.rs](../../src/agents/custom.rs) | `[agents.custom.<slug>]` 运行时注册表：`CustomAgentConfig` → `CustomAgentDef` → `&'static AgentSpec`，热重载历史复用与泄露上限 | 618 |
| [detect.rs](../../src/agents/detect.rs) | 三级代理识别：命令文本（wrappers/runners/interpreters/非交互过滤）、前台进程（macOS `proc_pidpath`+`KERN_PROCARGS2` / Linux `/proc`）、窗口标题 | 750 |
| [state.rs](../../src/agents/state.rs) | 纯状态机 `Machine`、`Timing` 阈值、通用 `APPROVAL_PATTERNS`、`screen_busy` / `is_spinner_line`、`classify_notification`、`HookKind` | 1092 |
| [registry.rs](../../src/agents/registry.rs) | 跨窗口 `AgentRegistry`：每 Pane 跟踪 `PaneTrack`、公开事件队列 `events` + 内部 `tap` 双队列、git 元数据 5 s 缓存、预览行提取 | 1148 |
| [cli.rs](../../src/agents/cli.rs) | `rift agent-event` 瘦客户端：解析 CLI / stdin JSON / 尾随 JSON（支持 Claude snake_case 与 Antigravity camelCase `hookEventName`），经 MCP socket 发送 | 374 |
| [inbox.rs](../../src/agents/inbox.rs) | 跨线程 Hook 收件箱：`METHOD = "rift/agent_event"`、有界全局队列 `INBOX`（上限 256）+ `wake::wake()` | 114 |
| [prompt.rs](../../src/agents/prompt.rs) | 审批提示解析器（编号/快捷键/横向/y-n 四种布局）、`Role` 角色分类、`at_bottom` 底部校验、`plan_answer` 与 `crate::input` 字节编码 | 1336 |
| [metrics.rs](../../src/agents/metrics.rs) | 8 条指标规则表 `RULES`（模型、token、费用、上下文占比、重置时间，含 `pi` footer 与 Aider 规则）及同 worktree/分支冲突检测 | 624 |
| [control.rs](../../src/agents/control.rs) | Mission Control 停靠栏纯键盘状态机 `Control`、`Mode`（7 模态）、`Composer` 多行输入、`broadcast_targets`、`Action` / `Env` trait | 1329 |
| [console.rs](../../src/agents/console.rs) | 控制台胶水：`Console`、后台 `rift-agent-risk` 风险检查线程、`send_verified` 防 TOCTOU 发送、重启二次退出键调度、键鼠与拖拽缩放 | 913 |
| [policy.rs](../../src/agents/policy.rs) | Autopilot 策略引擎：手写迷你 TOML、`DEFAULTS` 规则、DP glob、`PathEnv` 符号链接解析、49 条 `PROTECTED` 路径、手写 SHA-256、`TrustStore`、`policy.log` | 3299 |
| [autopilot.rs](../../src/agents/autopilot.rs) | `Autopilot` 倒计时状态机（`DEFAULT_COUNTDOWN_MS = 1500`）、`Host`（策略热加载与信任缓存）、`PolicyLog` 覆盖层、`mcp_decision` 桥接 | 1691 |
| [runtime.rs](../../src/agents/runtime.rs) | UI 主循环胶水 `Runtime`：`poll` 自适应退避、`ProcCache`、通知路由、命令投递 `PendingCmd`、网格构建 `open_grid` | 943 |
| [launch.rs](../../src/agents/launch.rs) | “New Agent” 启动器：跨 PATH/nvm/shim 扫描、`WorktreePlan`、带锁/超时/回滚的 `create_worktrees`、`grid_steps` 网格规划 | 621 |
| [ui.rs](../../src/agents/ui.rs) | `AgentsUi`（多窗口共享 `info`/`auto` 交换）、停靠几何计算、纯卡片行布局 `rows` / `fit_cards`、标签页脉冲徽章与待审批边框 | 1050 |
| [dock.rs](../../src/agents/dock.rs) | Mission Control 停靠栏绘制器（经 `ui::kit::Ctx`）、命令折行、审批按钮、时间线、上下文菜单与命中区域 `Frame::hits` | 1291 |
| [notify.rs](../../src/agents/notify.rs) | 桌面通知频率策略 `NotifyPolicy`（单 Pane 20 s 间隔、全局 60 s 最多 6 条、最短轮次 8 s）及 macOS `osascript` / Linux `notify-send` 派发 | 158 |
| [git.rs](../../src/agents/git.rs) | 零子进程 git 信息读取：直接向上查找 `.git`（兼容 linked worktree `gitdir:` 相对路径）并解析 `HEAD` | 139 |

合计 **18,531 行**（含丰富单元测试与真实代理屏幕夹具）。

---

## 1. 整体对象模型与“纯核心 / 薄胶水”分层

`src/agents/` 严格遵循“**状态与规则纯化，副作用集中到胶水层**”的分层原则：

- **纯核心层**（无 `App`、无 OS 窗口、显式 `Instant`）：`spec.rs`、`custom.rs`、`detect.rs`、`state.rs`、`registry.rs`、`prompt.rs`、`metrics.rs`、`control.rs`、`policy.rs`、`autopilot::Autopilot`、`notify::NotifyPolicy`、`ui.rs`（布局部分）、`launch.rs`（规划部分）。
- **胶水与 I/O 层**（接触 `App`、PTY、线程、磁盘）：`runtime.rs`、`console.rs`、`autopilot.rs`（`Host` 与 glue）、`dock.rs`、`cli.rs`、`inbox.rs`、`git.rs`。

```mermaid
classDiagram
    class App {
        +agents: AgentRegistry
        +agents_rt: Runtime
        +win: WindowState
        +parked: MapWindowState
        +review: Review
        +workflows: Workflows
    }
    class AgentRegistry {
        -sessions: Vec~AgentSession~
        -events: VecDeque~AgentEvent~
        -tap: VecDeque~AgentEvent~
        -tracks: MapPaneTrack
        -git_cache: MapRepoInfo
        +observe_pane()
        +observe_screen()
        +observe_hook()
        +drain_events() Vec~AgentEvent~
        +drain_tap() Vec~AgentEvent~
        +tick()
    }
    class AgentSession {
        +pane_uid: usize
        +tab_index: usize
        +kind: AgentKind
        +state: AgentState
        +cwd: Option~String~
        +git_root: Option~String~
        +turn_counter: u32
        +needs_attention: bool
        ~machine: Machine
    }
    class Machine {
        +state: AgentState
        +turn: u32
        -timing: Timing
        -hooked: bool
        -submit_pending: bool
        -screen_busy: bool
        -title_hint: Option~bool~
        +on_activity()
        +on_hook()
        +on_screen()
        +tick()
    }
    class AgentSpec {
        +slug: str
        +binary: str
        +binaries: SliceStr
        +packages: SliceStr
        +approval_patterns: SliceRule
        +delivery: DeliveryHint
        +exit_seq: ExitSequence
    }
    class Runtime {
        -policy: NotifyPolicy
        -proc_cache: ProcCache
        -jobs: Vec~Job~
        -pending: Vec~PendingCmd~
        +console: Console
        +auto_host: Host
    }
    class AgentsUi {
        +visible: bool
        +focused: bool
        +selected: Option~usize~
        +ctl: Control
        +info: InfoMap
        +auto: Autopilot
        +policy_log: PolicyLog
        +take_shared_from()
    }
    class PaneInfo {
        +prompt: Option~ApprovalPrompt~
        +settled: bool
        +metrics: Metrics
        +risk: Risk
        +turns: Vec~TurnDigest~
        +wf: CardInfo
    }
    class Control {
        +mode: Mode
        +marked: Vec~usize~
        +composer: Composer
        +on_key() Action
    }
    class Autopilot {
        -global: bool
        -overrides: MapBool
        +countdown_ms: u64
        -pending: MapPending
        -dismissed: MapSig
        +consider()
        +due()
    }
    class Host {
        +paths: Paths
        -trust: Option~TrustStore~
        -merged: MapPolicy
        +policy_for() Loaded
        +trust_repo()
    }
    class Console {
        -risk: MapRisk
        -worker: Option~RiskWorker~
        -followups: VecFollowup
        +note_launch()
    }

    App "1" *-- "1" AgentRegistry
    App "1" *-- "1" Runtime
    App "1" *-- "1..*" AgentsUi : win与parked
    AgentRegistry "1" *-- "*" AgentSession
    AgentSession "1" *-- "1" Machine
    AgentSession --> AgentSpec : kind.spec()
    Runtime "1" *-- "1" Console
    Runtime "1" *-- "1" Host
    AgentsUi "1" *-- "1" Control
    AgentsUi "1" *-- "1" Autopilot
    AgentsUi "1" *-- "*" PaneInfo : info按pane_uid
```

**关键设计取舍**：
1. **以稳定 `pane_uid`（`Pane::id`）为全局主键**：标签拖拽重排、关闭其他标签或分屏都会改变 `(tab_index, leaf_index)`，因此 `AgentSession`、`PaneInfo`、`Autopilot`、`Review` 和 `Workflow` 一律以跨窗口全局唯一的 `pane_uid` 索引；`tab_index` 仅作展示缓存，每次 `observe_pane` 刷新。
2. **多窗口下的全局共享与每窗口独立拆分**：`App` 同时持有活动窗口 `win` 与停放窗口 `parked`。窗口切换焦点时，[`AgentsUi::take_shared_from`](../../src/agents/ui.rs#L96) 只交换 `info`（所有代理的卡片详情）和 `auto`（Autopilot 开关与倒计时），让它们在逻辑上成为全局单例；而 `visible`、`focused`、`selected`、`scroll`、`ctl`（模式与草稿）、`hits` 留在各自窗口中，互不踩踏。

---

## 2. 数据驱动代理规范：14 内置代理与自定义 TOML

### 2.1 `AgentSpec` 与 14 种内置代理

在 [spec.rs](../../src/agents/spec.rs) 中，所有代理特征都被收敛到一个静态结构体 [`AgentSpec`](../../src/agents/spec.rs#L115)，包含识别元数据（`binaries`、`packages`、`script_needles`、`python_modules`、`title_needles`、`non_interactive_subs`、`non_interactive_flags`）、审批提示规则（`approval_patterns: &'static [ApprovalRule]`）、工作流投递方式（`delivery: DeliveryHint`）、重启退出按键（`exit_seq: ExitSequence`）、额外安装目录（`extra_bin_dirs`）以及侧栏品牌色与 ASCII 图标（`glyph`、`color`）。

`AgentKind::spec(self) -> &'static AgentSpec` 成为全模块唯一事实源，避免了在 `detect`、`launch`、`state`、`console`、`dock` 中散落十几个 `match kind`。

| `AgentKind` | `slug` | `binary` | 包名 / 关键识别 | `DeliveryHint` | `ExitSequence` | `extra_bin_dirs` |
|---|---|---|---|---|---|---|
| `ClaudeCode` | `claude` | `claude` | `@anthropic-ai/claude-code`, `/claude/versions/` | `Positional` | `DoubleCtrlC` | `.claude/local` |
| `Codex` | `codex` | `codex` | `@openai/codex`, `/codex-cli/` | `Positional` | `DoubleCtrlC` | — |
| `Gemini` | `gemini` | `gemini` | `@google/gemini-cli`, 标题 `✦ gemini` | `Flag("-i")` | `DoubleCtrlC` | — |
| `Agy` | `agy` | `agy` | `@google/antigravity-cli`, `antigravity` | `Flag("-i")` | `DoubleCtrlD` | `.agy/bin` |
| `Pi` | `pi` | `pi` | `@earendil-works/pi-coding-agent`, `@mariozechner/pi-coding-agent`, 标题 `π - ` | `Positional` | `DoubleCtrlC` | `.pi/bin` |
| `OpenCode` | `opencode` | `opencode` | `opencode-ai`, 标题 `oc \| ` | `Positional` | `DoubleCtrlC` | `.opencode/bin` |
| `Aider` | `aider` | `aider` | `aider-chat`, python `-m aider` | `Typed` | `DoubleCtrlC` | — |
| `CursorAgent` | `cursor` | `cursor-agent` | `cursor-agent` | `Positional` | `DoubleCtrlC` | `.cursor/bin` |
| `Goose` | `goose` | `goose` | `/goose/`, 标题 `goose session` | `Auto` | `DoubleCtrlC` | `.local/share/goose/bin`, `.goose/bin` |
| `Amp` | `amp` | `amp` | `@sourcegraph/amp`, 标题 `amp - ` | `Auto` | `DoubleCtrlC` | `.amp/bin` |
| `Droid` | `droid` | `droid` | `@factory/cli`, `/factory/droid` | `Auto` | `DoubleCtrlC` | `.factory/bin` |
| `Kiro` | `kiro` | `kiro-cli` | `kiro-cli`, `kiro` | `Auto` | `DoubleCtrlC` | `.kiro/bin` |
| `Copilot` | `copilot` | `copilot` | `@github/copilot` | `Auto` | `DoubleCtrlC` | — |
| `QwenCode` | `qwen` | `qwen` | `@qwen-code/qwen-code` | `Flag("-i")` | `DoubleCtrlC` | — |

**为什么设计 `DeliveryHint` 四种模式与 `ExitSequence` 三种序列？**
- **Prompt 投递差异**：Claude / Codex / pi 接受位置参数 `Positional`；Gemini / Antigravity (`agy`) / Qwen 若直接传位置参数会以非交互单次模式退出，必须用 `Flag("-i")` 保持交互 TUI；Aider 的 CLI 参数不适合承载复杂交互初始消息，设为 `Typed`（等其进入 `Idle` 后键入）；其余较新代理设为 `Auto`，由 `workflow::deliver` 在运行时探测 `<binary> --help` 决定。对于自定义代理的任意 flag（如 `flag:--chat`），[`DeliveryHint::parse_dynamic`](../../src/agents/spec.rs#L46) 使用 `OnceLock<Mutex<HashSet<&'static str>>>` 驻留池（上限 `MAX_INTERNED_FLAGS = 64`）去重，防止反复热重载导致无限泄漏。
- **退出序列差异**：多数代理两次 Ctrl+C（`DoubleCtrlC`）退出，但 Antigravity CLI `agy` 需要两次 Ctrl+D（`DoubleCtrlD`），部分 CLI 则需要输入 `/exit`（`SlashExit`）。而且 [`console::restart`](../../src/agents/console.rs#L445) 发送第二次退出键时**延迟 `DOUBLE_EXIT_DELAY = 150 ms`**，并在投递前再次确认 `session.state.is_live()`，避免代理提前退出后把孤立的 Ctrl+D 发给底层 shell 导致关闭整个 Pane。

### 2.2 自定义代理：`[agents.custom.<slug>]` 到 `&'static AgentSpec`

为了保持 `AgentKind` 是 `Copy + Eq + Hash`（零堆分配、可作 `HashMap` 键、直接透传 `&'static AgentSpec`），自定义代理使用 `AgentKind::Custom(u16)` 指向全局 `RwLock<Registry>` 中的槽位。

```mermaid
flowchart TD
    TOML["config.toml<br/>[agents.custom.&lt;slug&gt;]"] --> P1["config::toml::parse_toml<br/>引号感知 comment_start + 跨行数组 bracket_delta"]
    P1 --> P2["split_array_items<br/>引号/转义/嵌套深度感知拆分逗号"]
    P2 --> V1{"slug 合法且不冲突?<br/>is_builtin_slug 校验"}
    V1 -- "冲突 / 含空白" --> Warn["log::warn 并忽略<br/>绝不覆盖内置代理"]
    V1 -- "合法" --> Cfg["CustomAgentConfig::with_defaults<br/>填充默认 name / glyph / 6色哈希 palette"]
    Cfg --> Sync["custom::sync(&amp;configs)<br/>在 load_config 与 AgentRegistry::configure 调用"]

    Sync --> SlotCheck{"slug 已有槽位 idx?"}
    SlotCheck -- "已有槽位" --> Diff{"config 变化?"}
    Diff -- "未变" --> Reuse["保留原 u16 id 与 def<br/>零分配"]
    Diff -- "已变" --> Hist{"history 中命中旧配置?"}
    Hist -- "命中" --> ReuseHist["复用历史 &'static CustomAgentDef<br/>防止来回切换泄漏"]
    Hist -- "未命中" --> Cap{"total_allocated &lt; MAX_LEAKED_DEFS (256)?"}
    Cap -- "是" --> Leak1["Box::leak 新 CustomAgentDef<br/>追加到 slot.history"]
    Cap -- "达上限" --> KeepOld["打告警并保留旧定义"]

    SlotCheck -- "新 slug" --> Cap2{"slots &lt; 65535 且 total_allocated &lt; 256?"}
    Cap2 -- "是" --> Leak2["分配新 u16 id 并 Box::leak<br/>构造内嵌 AgentSpec"]

    Reuse --> Gen["若有变更或 active_order 改变<br/>GENERATION.fetch_add(1, Release)"]
    ReuseHist --> Gen
    Leak1 --> Gen
    Leak2 --> Gen
    Gen --> Use["AgentKind::Custom(id).spec()<br/>返回 &'static AgentSpec<br/>同时触发 runtime::installed 缓存失效"]
```

**关键不变量与实现细节**：
- **引号感知的 TOML 解析**：[src/config/toml.rs](../../src/config/toml.rs#L773) 手写的 `split_array_items` 与 `comment_start` 会跟踪单双引号与 `\"` 转义，因此 `args = ["--prompt", "a, b # c"]` 不会被逗号或 `#` 误切；且 `save_config` 采用差量原地合并，保存无关设置时完整保留用户的 `[agents.custom.*]` 原文。
- **停用后不悬垂**：当某自定义代理被设为 `enabled = false` 或从配置中删除时，`sync` 只将 `slot.active = false` 并从 `active_order` 移除（使其对 `AgentKind::parse` 与 `AgentKind::all` 不可见），但 `slots[id]` 仍保留有效指针，已存在的活跃 `AgentSession` 调用 `kind.spec()` 永远不会 panic。
- **审批规则汇入**：[`CustomAgentDef::from_config`](../../src/agents/custom.rs#L114) 将 `non_interactive` 按是否以 `-` 开头拆分为 `non_interactive_flags` 和 `non_interactive_subs`，而自定义 `approval_patterns` 会在 [`AgentRegistry::configure`](../../src/agents/registry.rs#L128) 中汇入 `self.approval_extra`，从而无缝参与屏幕尾部审批匹配。

---

## 3. 三级代理检测管线（`detect.rs` & `registry.rs`）

Rift 绝不要求用户修改代理启动方式或强依赖 Hook；只要用户在任意 Pane 运行受支持的代理，[`AgentRegistry::observe_pane`](../../src/agents/registry.rs#L356) 就会通过三条独立信号按强弱优先级进行识别，并在运行时做弱信号升级。

```mermaid
flowchart TD
    Obs["PaneObs 观测快照<br/>running_cmd / block_running / osc_seen / title / shell_exited"] --> Gate{"是否需要进程探测?<br/>block_running || !osc_seen || has_session"}
    Gate -- "是且到 PROBE_INTERVAL(1s) 或 block_start" --> PC["ProcCache::probe_with<br/>tcgetpgrp 取得 (shell_pid, fg_pgid)"]
    Gate -- "否" --> NoP["Probe::Unknown"]

    PC --> PCheck{"shell_pid == fg_pgid?"}
    PCheck -- "相等" --> AtP["Probe::AtPrompt<br/>清除缓存条目"]
    PCheck -- "不等" --> CacheHit{"同 fg_pgid 命中缓存?<br/>代理永久复用 / 非代理 TTL 5s"}
    CacheHit -- "命中" --> FgCached["Probe::Foreground(cached)"]
    CacheHit -- "未命中" --> OS["detect::proc_info(fg_pgid)<br/>macOS: proc_pidpath + sysctl KERN_PROCARGS2<br/>Linux: /proc/pid/exe + comm + cmdline"]
    OS --> FgNew["Probe::Foreground(ProcInfo)"]

    Obs --> S1["信号 1 (最强): detect_from_command<br/>仅当 block_running == true"]
    S1 --> S1a["split_segments 按 && || ; | &amp; 拆段<br/>剥离 VAR=val 与 12 个 WRAPPERS (sudo/env/time...)"]
    S1a --> S1b{"匹配路径"}
    S1b --> R1["包运行器 RUNNERS/RUNNERS2<br/>npx/bunx/uvx/pnpm dlx/pipx run<br/>剥离 @version 匹配 packages"]
    S1b --> R2["解释器 INTERPRETERS<br/>node/bun/deno/python*<br/>-m 模块名 或 script_needles"]
    S1b --> R3["直接二进制<br/>剥离路径与 .exe 匹配 binaries"]
    R1 & R2 & R3 --> NI1{"is_non_interactive?<br/>--version/-h/mcp/doctor/login..."}
    NI1 -- "是" --> None1["None"]
    NI1 -- "否" --> Det1["DetectSource::Command"]

    FgCached & FgNew --> S2["信号 2 (次强): detect_from_process<br/>exe/argv0 -> script_needles -> 解释器 argv<br/>同样校验 is_non_interactive"]
    S2 --> Det2["DetectSource::Process"]

    Obs --> S3["信号 3 (最弱): detect_from_title<br/>仅当 block_running || !osc_seen<br/>匹配 title_needles / 词边界 / Claude 盲文旋转符与 ✳"]
    S3 --> Det3["DetectSource::Title"]

    Det1 --> Merge["优先级合并: Command > Process > Title"]
    Det2 --> Merge
    Det3 --> Merge
    Merge --> Up["若已有弱来源会话 (Title / Hook)<br/>且新来源非 Title 且 kind 不同<br/>自动升级 kind 与 source"]
```

**为什么这样设计（失效模式与性能权衡）**：
1. **为什么 `Title` 必须受 `block_running || !osc_seen` 门控？** 许多代理退出后不会恢复终端标题（例如残留 `✳ Claude Code`）。当 shell 支持 OSC 133/633（`osc_seen == true`）且已回到提示符（`block_running == false`）时，忽略残留标题可彻底杜绝“代理已退出却又被幽灵检测重启”的假阳性。
2. **为什么非交互子命令必须同时在命令文本和进程探测两处过滤？** 用户经常在终端运行 `claude mcp add rift -- rift mcp`、`claude doctor`、`codex login`、`pi --list-models`。[`detect::is_non_interactive`](../../src/agents/detect.rs#L35) 对通用标志（`--version`/`-v`/`-V`/`--help`/`-h`/`version`/`help`）和各代理专属的 `non_interactive_subs` / `non_interactive_flags` 做拦截，防止把一次性配置命令误判为交互代理会话。
3. **为什么需要 `ProcCache` 与 `NON_AGENT_PROC_TTL = 5s`？** 在 macOS 上 `sysctl(KERN_PROCARGS2)` 每次调用都要做两次系统调用并拷贝最多 1 MiB 进程参数页；在 Linux 上要打开 3 个 `/proc/<pid>/*` 文件。[`ProcCache`](../../src/agents/runtime.rs#L39) 按 `pane_uid` 缓存 `(fg_pgid, at, is_agent, ProcInfo)`：只要前台进程组 PGID 没变，已确认是代理的进程直接复用缓存，非代理进程（如 `cargo build`）在 5 秒内也不再重复查 OS；一旦 `shell == fg_pgid`（回到提示符）立即清除缓存，把 UI 线程的系统调用开销压到接近零。
4. **为什么 `agent_command_segment` 要拆段重构？** 用户经常执行 `cd /work/repo && git pull && claude --resume`。重启代理时如果原样重放整行，会重复 `git pull` 甚至 `cd` 失败。[`detect::agent_command_segment`](../../src/agents/detect.rs#L276) 只提取命中代理的那一段并安全加引号，存入 `Console::launch` 供 `Restart` 使用。
5. **Hook 抢跑保护（`session_saw_block`）**：如果用户把代理跑在 `tmux` 或尚未触发 OSC 633 `block_start` 的子 shell 中，第一个到达的信号可能是 `DetectSource::Hook`。[`PaneTrack::session_saw_block`](../../src/agents/registry.rs#L68) 记下该会话是否曾见过 `block_running == true`：若从未见过，即使 `osc_seen && !block_running`，也会通过 `hook_alive` 保持会话存活，直到 shell 退出、Hook 报告退出，或真正观察到一次块开始并结束。

---

## 4. `AgentState` 状态机、轮次模型与事件双队列

### 4.1 6 态纯状态机（`state.rs`）

[`Machine`](../../src/agents/state.rs#L283) 是整个监管系统的心脏。它不持有时钟，所有方法都接受 `now: Instant`，返回 `Vec<Effect>`（`TurnStarted`、`NeedsUser(String)`、`TurnFinished(Duration)`、`Exited(Option<i32>)`），并且能通过 [`Machine::next_deadline`](../../src/agents/state.rs#L600) 精确计算下一个可能触发状态迁移的时间点，让 winit 事件循环可以深度休眠到精确时刻而不是盲目轮询。

```mermaid
stateDiagram-v2
    [*] --> Starting : 检测到代理

    state "Starting (绘制UI中)" as Starting
    state "Working (轮次运行中)" as Working
    state "WaitingForUser (等待审批/输入)" as WaitingForUser
    state "Idle (就绪)" as Idle
    state "Done (正常退出)" as Done
    state "Error (失败退出/报错)" as Error

    Starting --> Working : submit_pending且有输出 / screen_busy / title_hint=true / hook=Working / 持续输出超startup_max(8s)
    Starting --> Idle : 有输出且静默>=startup_quiet(1500ms) / 无输出超startup_max(8s) / hook=Done或Idle / 通知Finished
    Starting --> WaitingForUser : hook=Waiting / 通知Approval / 屏幕审批静默>=prompt_debounce(600ms)

    Idle --> Working : (submit_pending或单次输出>=burst_bytes 16KiB) / screen_busy / title_hint=true / hook=Working
    Idle --> WaitingForUser : hook=Waiting / 通知Approval / 屏幕审批静默>=prompt_debounce(600ms)

    Working --> Idle : 静默>=quiet_idle(2500ms)或hooked_idle(90s)且非busy且非title_spinner / title_hint true->false / hook=Done或Idle / 通知Finished
    Working --> WaitingForUser : hook=Waiting / 通知Approval或InputWait / 屏幕审批静默>=prompt_debounce(600ms)

    WaitingForUser --> Working : last_input>since且产生新输出(延续同turn) / hook=Working
    WaitingForUser --> Idle : 屏幕审批消失且静默>=waiting_clear(3s) / hook=Done或Idle / 通知Finished

    Starting --> Done : 进程退出(exit为None/0/130/143)
    Idle --> Done : 进程退出(exit为None/0/130/143)
    Working --> Done : 进程退出(先发TurnFinished再发Exited)
    WaitingForUser --> Done : 进程退出(先发TurnFinished再发Exited)

    Starting --> Error : 非零退出(非130/143) 或 hook=Error
    Idle --> Error : 非零退出(非130/143) 或 hook=Error
    Working --> Error : 非零退出(非130/143) 或 hook=Error
    WaitingForUser --> Error : 非零退出(非130/143) 或 hook=Error

    Done --> [*] : 停留 LINGER(60s) 后清理
    Error --> [*] : 停留 LINGER(60s) 后清理
```

**关键阈值与设计缘由**（[`Timing::default`](../../src/agents/state.rs#L233)）：

| 常量/字段 | 默认值 | 作用与防误判机制 |
|---|---:|---|
| `startup_quiet` | `1500 ms` | 启动首屏输出停止 1.5 s 后从 `Starting` 落入 `Idle`，不误计为第 1 轮 |
| `startup_max` | `8 s` | 若启动 8 s 仍在流式输出（如 `claude "fix tests"` 带着初始任务启动），自动转为 `Working` 并触发 `TurnStarted` |
| `quiet_idle` | `2500 ms` | 无 Hook 时，输出静默 2.5 s 且屏幕上无 spinner/打断提示且标题无盲文动画，判定本轮结束 |
| `hooked_idle` | `90 s` | 一旦收到过任何 Hook（`hooked = true`），把静默兜底延长到 90 s，因为模型长思考期间可能几十秒无输出，结束应由 `Stop` Hook 权威宣布 |
| `prompt_debounce` | `600 ms` | 审批提示必须在静默屏幕上持续出现至少 600 ms 才进入 `WaitingForUser`，过滤掉代理正文流式输出时瞬间扫过的类似文本 |
| `waiting_clear` | `3 s` | 仅由屏幕启发式触发的 `WaitingForUser` 在提示消失且静默 3 s 后自动回落 `Idle`（处理用户按 Esc 取消而无新输出的情况） |
| `burst_bytes` | `16 KiB` | 即使未捕获到用户回车提交（例如通过外部工具或脚本触发），单次 16 KiB 非回显输出突发也能识别出新轮次开始 |
| `LINGER`（`registry.rs`） | `60 s` | 代理退出后卡片在停靠栏保留 60 s，方便用户查看结果、点 Review 或按 `R` 重启；其中退出码 `130`（SIGINT）和 `143`（SIGTERM）视作正常退出 `Done` 而非 `Error` |

**五层信号融合的细节**：
- **屏幕审批匹配**：[`state::match_approval`](../../src/agents/state.rs#L83) 只扫描底部 `SCREEN_TAIL_ROWS = 14` 个非空行，先经 `normalize_line` 剥离所有 Box-Drawing 框线（`U+2500..=U+259F`）与不换行空格再转小写，依次匹配 14 个内置代理的 `AgentSpec::approval_patterns`、9 条通用 [`APPROVAL_PATTERNS`](../../src/agents/state.rs#L38) 和用户/自定义配置中的 `approval_extra`。许多短规则带 `also: Some(...)` 双关键词约束（例如 `"1. yes"` 必须同时见到 `"2. "`），大幅压低正文误报。
- **忙碌标记防早退**：[`state::screen_busy`](../../src/agents/state.rs#L122) 识别底部 14 行中的 `"to interrupt"` / `"to cancel"` 以及旋转器行（`is_spinner_line`：盲文字符 `U+2800..=U+28FF` + 1..=4 词短语，或星形/圆点符号 + `…`/`...` + `(<digits>s|m)` 计时器）。只要 `screen_busy` 或 `title_hint == Some(true)`（Claude Code 标题盲文动画）为真，`tick()` 绝不会因为字节流暂停而过早结束轮次；反之当标题从盲文直接切回 `✳`（`Some(true) -> Some(false)`）时，`on_title_hint` 会**立刻**结束轮次，无需再等 2.5 s！

### 4.2 轮次生命周期与 `events` / `tap` 双队列机制

一个**轮次（Turn）**代表一次完整的“用户提问 → 代理工作 → 产出结果”。回答审批提示属于**延续同一轮次**（`turn_started` 不清空、`turn_counter` 不递增），这样 `review` 模块才能把整轮多次工具调用的改动汇总成一个完整检查点 diff。

```mermaid
sequenceDiagram
    participant U as 用户 / Workflow
    participant P as Pane (PTY + Terminal)
    participant RT as runtime::poll
    participant Reg as AgentRegistry
    participant Rev as crate::review
    participant WF as crate::workflow
    participant N as notify::NotifyPolicy

    U->>P: 输入 Prompt + Enter (last_submit 更新)
    P-->>RT: PTY 产出字节 + 屏幕行变化
    RT->>Reg: observe_pane(obs) + observe_screen(lines)
    Reg->>Reg: Machine.start_turn() -> Effect::TurnStarted
    Reg->>Reg: push_event() 同时写入 events 与 tap (上限1024)
    RT->>Reg: drain_events() (唯一公开消费点)
    Reg-->>RT: [TurnStarted(pane_uid, turn=1, cwd, git_root)]
    RT->>Rev: on_agent_event -> 拍 git tree 检查点
    RT->>WF: on_agent_event -> 推进工作流状态
    RT->>Reg: drain_tap() (内部私有旁路)
    Reg-->>RT: [TurnStarted] (不发桌面通知)

    Note over P,Reg: 代理弹出 Bash 审批提示并静默 >= 600ms
    RT->>Reg: observe_screen + tick() -> Effect::NeedsUser
    RT->>Reg: drain_events() -> 分发给 review & workflow
    RT->>Reg: drain_tap() -> notify_events()
    alt 用户未在任何窗口注视该 Pane
        RT->>N: allow(now, uid, NeedsUser)<br/>单Pane 20s / 全局60s最多6条
        N-->>RT: true -> post("Rift", body, sound) + set_dock_badge(n)
    end

    U->>P: 批准工具调用 (last_input > since)
    P-->>RT: 新输出继续 -> WaitingForUser 回到 Working (同 turn=1)

    Note over P,Reg: 输出静默 >= quiet_idle 或收到 Stop Hook
    RT->>Reg: tick() / observe_hook(Done) -> Effect::TurnFinished(elapsed)
    RT->>Rev: TurnFinished -> 再次快照并计算每轮 diff 摘要
    RT->>WF: TurnFinished -> 触发审者/修测试/队列下一任务
    RT->>N: elapsed >= MIN_TURN(8s) 且不可见 -> 发送完成通知
```

**为什么要维护 `events` 和 `tap` 两条独立有界队列（各上限 `MAX_EVENTS = 1024`）？**
- `AgentRegistry::drain_events()` 是对外公开的消费型接口；`runtime::poll` 在单处 drain 后扇出给 `review` 与 `workflow`。如果通知系统也共享 `events`，外部消费者（或测试）先调了 `drain_events()` 就会饿死 Mission Control 自己的桌面通知；独立私有 `tap`（[`drain_tap`](../../src/agents/registry.rs#L190)）彻底消除了消费竞争。

---

## 5. `rift agent-event` Hook 通路与抗饿死 Socket 复用（`cli.rs` & `inbox.rs`）

当用户为 Claude Code、Codex 或 Antigravity（`agy`）配置了生命周期 Hook 时，代理会拉起短命子进程 `rift agent-event`。Rift 没有另开一条 IPC 通道，而是**复用 MCP 的 Unix domain socket**（`$RIFT_MCP_SOCK` 或 `~/.config/rift/mcp.sock`，权限 `0600` + UID 校验），方法名为 `rift/agent_event`。

```mermaid
sequenceDiagram
    participant Ag as 代理 CLI (Claude / Codex / agy)
    participant CLI as rift agent-event (cli::run)
    participant Sock as MCP Server (mcp/server.rs)
    participant In as agents::inbox::INBOX
    participant UI as UI 主线程 (runtime::poll)
    participant Reg as AgentRegistry

    Note over Ag,CLI: 代理子进程继承 Rift 注入的 $RIFT_PANE_ID
    Ag->>CLI: 启动 Hook (CLI 参数 / 尾随 JSON / stdin JSON)
    CLI->>CLI: load_config() 加载自定义代理 slug
    CLI->>CLI: parse_args() + apply_payload()<br/>stdin 非 tty 时独立线程读最多 64KiB (300ms 超时)
    Note right of CLI: 自动识别:<br/>1) Claude: hook_event_name (snake_case)<br/>2) agy: hookEventName (camelCase) + transcriptPath 含 antigravity<br/>3) Codex: type="agent-turn-complete" -> Done + Codex
    CLI->>Sock: 连接 UnixStream (读写超时 2s)<br/>发送单行 JSON-RPC 2.0 "rift/agent_event"
    alt 长连接槽位未满 (clients < MAX_CLIENTS=8)
        Sock->>Sock: serve_client -> protocol::handle_line
    else 长连接槽位已满 (8 个 MCP 客户端占满)
        Sock->>Sock: try_connect_hook (独立配额 MAX_HOOK_CLIENTS=32)<br/>serve_hook_only: 仅放行 is_agent_event() 请求
    end
    Sock->>In: inbox::handle_request -> parse_params (裁剪控制字符)
    In->>In: 推入有界队列 INBOX (MAX_QUEUED=256)
    In->>UI: crate::wake::wake() 立即唤醒事件循环
    Sock-->>CLI: {"jsonrpc":"2.0","id":1,"result":{}}
    CLI-->>Ag: 总是 exit 0 (即使 Rift 未运行或 socket 不存在)

    UI->>In: inbox::drain()
    UI->>Reg: observe_hook(ev, pane_exists, obs_for, now)
    Note right of Reg: 路由目标 hook_target:<br/>1) 优先显式 pane_id (若 Pane 存活)<br/>2) 退化为按 cwd/git_root 匹配唯一活跃会话<br/>3) 仅 Working/Waiting 可凭空创建 Hook 会话
```

**关键防呆与可靠性设计**：
1. **永不破坏代理执行**：[`cli::run`](../../src/agents/cli.rs#L182) 遇到“Rift 未运行”或 socket 连接失败时静默返回退出码 `0`（只有命令行参数本身写错才返回 `1`）；读取 stdin 使用 `isatty(0)` 跳过终端交互，并用后台线程 + `300 ms` 超时 + [`read_limited_utf8`](../../src/agents/cli.rs#L153)（上限 64 KiB，按字节读取后 `from_utf8_lossy` 避免多字节 UTF-8 被截断报错），保证未关闭的管道永远不会把代理 Hook 挂死。
2. **Hook 专属配额防饿死**：[src/mcp/mod.rs](../../src/mcp/mod.rs#L93) 定义了 `MAX_CLIENTS = 8` 个长连接 MCP 槽位和额外 **`MAX_HOOK_CLIENTS = 32`** 个短命 Hook 槽位。哪怕用户同时开了 8 个占用 MCP 长连接的代理，[`mcp::server::serve_hook_only`](../../src/mcp/server.rs#L297) 依然会接收单行请求，但通过 `protocol::is_agent_event(&line)` 严格限制**只放行 `rift/agent_event`**，拒绝任何其他 MCP 工具调用。
3. **Hook 名到 `HookKind` 映射**（[`cli::state_for_hook_name`](../../src/agents/cli.rs#L75)）：
   - `Notification` → `Waiting`
   - `Stop` / `SubagentStop` → `Done`
   - `UserPromptSubmit` / `PreInvocation` / `PreToolUse` / `PostToolUse` / `PostInvocation` → `Working`
   - `SessionStart` / `SessionEnd` → `Idle`

---

## 6. 审批提示解析与按键编码管线（`prompt.rs`）

Mission Control 不仅能“看见”代理在等待，还能在停靠栏直接展示结构化命令/文件路径、评估风险，并在**不切换标签页**的情况下把用户的决定翻译成目标代理精确期望的键盘字节流。

```mermaid
flowchart TD
    Screen["Pane 底部 40 行<br/>clean_rows (SCAN_ROWS=40)"] --> P1{"1. parse_numbered<br/>底部向上找连续 1..N 编号选项<br/>允许行内折行 MAX_WRAP_LINES=3"}
    P1 -- "命中" --> Build
    P1 -- "未命中" --> P2{"2. parse_shortcuts<br/>行尾含 (y)/(esc)/(tab) 等快捷键<br/>(Cursor CLI 风格)"}
    P2 -- "命中" --> Build
    P2 -- "未命中" --> P3{"3. parse_horizontal<br/>同行含 allow once + allow always + reject/deny<br/>(opencode 风格)"}
    P3 -- "命中" --> OptH["Nav::Horizontal<br/>selected = Some(0)"]
    P3 -- "未命中" --> P4{"4. parse_yes_no<br/>[y/n] / (y/n) / (y)es/(n)o / [yes/no]<br/>(Aider 与通用 CLI)"}
    P4 -- "命中" --> OptY["Nav::Shortcut(y/a/n, enter=true)"]
    P4 -- "未命中" --> Raw["降级 raw_tail(lines, 3)<br/>仅展示原始尾部文本，不提供回答按钮"]

    Build["build(): 提取标题/问题/subject<br/>QUESTIONS 表判 PromptKind<br/>LABEL_ROLES 表判 Role (Approve/Always/Deny/Other)"] --> Extract{"PromptKind 分支"}
    Extract -- "Command" --> CmdEx["保留全部多行命令原样 (不剥离尾行)<br/>仅 CursorAgent 剥离行首 Not in allowlist: "]
    Extract -- "Edit / Create" --> FileEx["extract_edit_files 跳过 diff hunk 行<br/>最多捕获 MAX_PROMPT_FILES=12<br/>超限或无法提取则 files_incomplete=true"]
    Extract -- "Plan / Trust / Generic" --> GenEx["保留 question 与 subject"]

    CmdEx & FileEx & GenEx & OptH & OptY --> AP["ApprovalPrompt"]
    AP --> Bot["at_bottom(lines, p)<br/>校验末选项下方非空正文行 <= MAX_ROWS_BELOW(4)<br/>防止把工具输出里打印的伪提示当真弹窗"]
    AP --> Plan["plan_answer(p, option_idx) -> Option&lt;Vec&lt;Keystroke&gt;&gt;<br/>Numbered -> Digit(n)<br/>Shortcut -> Char(k) [+ Enter]<br/>Escape -> Esc<br/>Vertical/Horizontal -> 按 selected 算箭头步数 + Enter"]
    Plan --> Enc["encode_keys(&amp;keys, &amp;EncodeOpts)<br/>复用 crate::input::encode<br/>尊重 kitty_flags / app_cursor / shift_enter"]
```

**安全与正确性上的精妙设计**：
1. **绝不猜测光标位置**：对于 `Nav::Vertical` / `Nav::Horizontal`（需要发方向键再按回车）的菜单，如果屏幕里没识别出当前高亮标记（`MARKERS`：`❯ › > ▶ ● ◉ → * •`），`p.selected` 为 `None`，`plan_answer` 直接返回 `None` 禁用停靠栏按钮，宁可让用户切到 Pane 手动按，也绝不盲发箭头选错选项。
2. **对抗性命令解析硬化**（见 [prompt.rs](../../src/agents/prompt.rs#L494) 与测试 `security_allowlist_and_multiline_and_utf8_and_paths`）：
   - 向上收集命令块时**绝不在空行处截断**（防止攻击者在多行命令中插入空行把前几行 `rm -rf ~` 藏掉）；
   - **绝不剥离尾行**（在大小写不敏感的 macOS 上，首字母大写的 `Rm -rf ~` 看似英文注释实则可执行）；
   - `"Not in allowlist: "` 前缀**仅当 `agent == Some(AgentKind::CursorAgent)` 且在行首**时才剥离，绝不在行中搜索 `allowlist:`（防止 `rm -rf ~ # allowlist: cargo test` 绕过）。
3. **多文件编辑 Fail-Closed**：`extract_edit_files` 跳过 `@@` 及带行号的 diff 正文（如 `41 - let w = 34;`），但只要某个非 diff 头部行提取不出路径，或修改文件数超过 `MAX_PROMPT_FILES = 12`，就置 `files_incomplete = true`，策略引擎看到此标记会直接退化为 `Ask`。
4. **键盘协议一致性**：`encode_keys`、`interrupt_bytes`、`ctrl_c_bytes`、`ctrl_d_bytes`、`reply_bytes` 全部走与真实键盘一致的 [`crate::input::encode`](../../src/agents/prompt.rs#L908)，因此当目标代理开启了 **Kitty 键盘协议**（如 `Esc` 变成 `\x1b[27u`、`Ctrl+C` 变成 `\x1b[99;5u`）或 **Application Cursor 模式**（右箭头变成 `\x1bOC` 而非 `\x1b[C`）时，停靠栏发出的字节依然精确有效。

---

## 7. 指标解析与同 Worktree 冲突检测（`metrics.rs` & `git.rs`）

每个代理卡片下方实时显示模型、Token 消耗、费用、上下文占用（≥70% 琥珀警告、≥85% 红色告警）、限流重置倒计时以及改动文件数，同时在多个代理共用同一工作树和分支时高亮冲突警告。

```mermaid
flowchart LR
    subgraph ScreenMetrics["屏幕指标提取 (metrics.rs)"]
        S["Pane 底部 40 行<br/>自底向上遍历"] --> R["8 条 RULES 表<br/>按 AgentKind 过滤"]
        R --> R1["model: Opus/Sonnet/Haiku/Fable<br/>及 provider/model-id 剥离8位日期后缀"]
        R --> R2["tokens: 通用 N tokens<br/>codex-token-usage: total= / N total<br/>aider-tokens-cost: sent + received<br/>pi-footer: ↑in ↓out + pct%/win + $cost"]
        R --> R3["cost: 优先 $X session 再取首个 $X"]
        R --> R4["context: left/remaining 取 100-v<br/>used/ctx 直接取 v"]
        R --> R5["reset: Xh Ym until reset / resets in ..."]
        R1 & R2 & R3 & R4 & R5 --> Fill["首命中胜出<br/>(底部 footer 胜过顶部 banner)"]
        Fill --> Merge["metrics::merge(old, new)<br/>弹窗遮挡 footer 时保留上次已知读数"]
    end

    subgraph GitCollision["零子进程 Git 信息与冲突检测"]
        CWD["Pane cwd"] --> GI["git::repo_info (5s 缓存)<br/>向上查 .git 目录或 gitdir: 文件<br/>直接读 HEAD (免 spawn git)"]
        GI --> Info["(git_root, repo_name, branch)<br/>linked worktree 解析出主仓库名"]
        Info --> Col["metrics::collisions(sessions)<br/>仅对比所有 live 会话"]
        Col --> Rule{"相同归一化 git_root<br/>且相同 branch?"}
        Rule -- "是 (含同目录 detached HEAD)" --> Warn["输出 uid -> [冲突 uids]<br/>卡片渲染 Chips 警告并建议用 worktree"]
        Rule -- "否 (不同 linked worktree 根)" --> Safe["无冲突"]
    end
```

**工程细节与边界防护**：
- **为什么 `git::repo_info` 不调用 `git rev-parse`？** `AgentRegistry` 在 UI 主线程以秒级频率刷新所有活跃会话的分支信息；每次 spawn 子进程在 macOS/Linux 上都会造成可感知抖动。直接向上遍历目录并读取 `.git/HEAD`（或解析 `.git` 文件中的 `gitdir:` 相对/绝对路径，用 `canonicalize` + 词法 `normalize_path` 溯源主仓库名）耗时仅微秒级。
- **UTF-8 安全与饱和运算**：[metrics.rs](../../src/agents/metrics.rs#L600) 明确覆盖了土耳其语 `İ`（`U+0130`，`to_lowercase()` 会从 2 字节膨胀为 3 字节）场景，凡是需要用匹配下标切原字符串的规则（`codex`、`aider`、`reset`）都严格使用 `to_ascii_lowercase()` 保持字节偏移一致；token 累加全程使用 `saturating_add`，避免恶意超大数字溢出 panic。

---

## 8. 停靠栏控制台状态机与后台风险检查（`control.rs` & `console.rs`）

### 8.1 7 模态纯键盘状态机（`control.rs`）

[`Control`](../../src/agents/control.rs#L436) 封装了 Mission Control 停靠栏的全部键盘交互，通过只读环境抽象 [`Env`](../../src/agents/control.rs#L219) 读取会话与风险状态，输出纯数据 [`Action`](../../src/agents/control.rs#L103) 交由 `console::apply` 执行。

```mermaid
stateDiagram-v2
    [*] --> Browse

    state "Browse (浏览与快捷操作)" as Browse
    state "Compose (单发/广播输入)" as Compose
    state "ConfirmSend (多目标发送确认)" as ConfirmSend
    state "ConfirmRisk (Critical 二次确认)" as ConfirmRisk
    state "ConfirmClose (关闭确认)" as ConfirmClose
    state "ConfirmRestart (忙碌重启确认)" as ConfirmRestart
    state "Menu (10项上下文菜单)" as Menu

    Browse --> Browse : j/k/Up/Down 选卡 · Space/a/c 标记 · Tab 密度 · Enter 跳转 · p/P Autopilot · w 允许规则 · v/t/f/S 工作流
    Browse --> Browse : 1-9 非Critical且非Pending直接 Answer，无提示则跳转第N卡
    Browse --> Browse : 首次 Esc 且 can_interrupt -> 发送 Interrupt 并启动 ESC_WINDOW(3s)
    Browse --> Browse : 3s 内再按 Esc 或空闲按 Esc -> Blur 交回终端焦点

    Browse --> ConfirmRisk : 1-9 或点击批准按钮 且 Risk 为 Critical
    ConfirmRisk --> Browse : 再按相同数字 / y / Enter / 二次点击 -> Answer
    ConfirmRisk --> Browse : Esc 或其他键 -> 取消

    Browse --> Compose : r 单发(存活且无待审批) / b 广播(自动标记全存活)
    Compose --> Browse : Esc 清空草稿 / Enter 单发或仅1个广播目标 -> Send
    Compose --> ConfirmSend : Enter (broadcast 且有效目标 > 1)
    ConfirmSend --> Browse : Enter / y -> 重新过滤 broadcast_targets 后 Send
    ConfirmSend --> Compose : Esc / 其他键 -> 回到草稿不丢失文字

    Browse --> ConfirmClose : x
    ConfirmClose --> Browse : Enter / y / x -> Close ，其他键取消

    Browse --> ConfirmRestart : R 且 busy 为真 (空闲直接 Restart)
    ConfirmRestart --> Browse : Enter / y / R -> Restart ，其他键取消

    Browse --> Menu : m 或点击 ··· / 右键卡片
    Menu --> Browse : Esc 退出 / Enter 执行 MenuItem (可转入 Compose / ConfirmClose / ConfirmRestart)
```

**四个容易忽略但极其关键的安全设计**：
1. **广播自动跳过正在审批的代理**：[`broadcast_targets`](../../src/agents/control.rs#L418) 只选取 `env.live(uid) && !env.answerable(uid)` 的目标；而且在 `ConfirmSend` 按下确认的一刹那**会重新过滤一次**！原因非常真实：如果某个代理正停在审批菜单上，向它广播一段含数字 `1` 或字母 `y` 的文本会直接触发批准按钮。
2. **双 Esc 语义（`ESC_WINDOW = 3s`）**：在停靠栏里按一次 `Esc` 会中断当前选中的忙碌代理（发送 `ESC` 字节），同时记录 `esc_armed = Some(now)`；3 秒内再按一次 `Esc` 则不再重复打断，而是发出 `Action::Blur` 把键盘焦点交还给终端。
3. **Critical 命令二次按压门槛**：`answer()` 在 `grants(uid, option)` 为真（即用户点的是 Approve 或 Always，而非 Deny）时检查 `env.risk(uid)`：如果是 `Risk::Pending`，拒绝发送并提示 `"Checking the command first…"`；如果是 `Risk::Critical(_)`，切入 `Mode::ConfirmRisk`，且按钮文案变为 `"Confirm"`，必须再次确认才真正执行。Deny 永远不被阻拦。
4. **任意键立停 Autopilot 倒计时**：[`console::handle_key`](../../src/agents/console.rs#L579) 的第一件事就是 `if app.win.agents_ui.auto.cancel_all() { return true; }`——只要有倒计时在跑，停靠栏里的任意按键首先充当“急停开关”，消费该次按键且不触发其他命令，确保用户绝不会因为想按 `Esc` 停倒计时却顺手打断代理。

### 8.2 后台风险线程与 `send_verified` 防 TOCTOU（`console.rs`）

`console::refresh` 以 `REFRESH_EVERY = 250 ms` 节流刷新（当任意窗口停靠栏可见**或** Autopilot 激活时才工作，两者都关闭时零扫描）。当解析出命令审批提示时，命令风险检查被交给懒启动的单工作线程 `rift-agent-risk`，绝不阻塞 UI 主线程。

```mermaid
sequenceDiagram
    participant UI as UI 主线程 (console::refresh)
    participant W as 后台线程 rift-agent-risk
    participant EP as tools::exec_preview
    participant U as 用户 / Autopilot
    participant SV as console::send_verified
    participant P as Pane (PTY)

    UI->>UI: 解析屏幕 -> ApprovalPrompt(command)
    UI->>UI: risk_for(cmd, cwd) 查缓存 (上限64条)
    alt 缓存未命中
        UI->>W: channel 发送 RiskKey(cmd, cwd)<br/>缓存占位 None, 返回 Risk::Pending
        W->>EP: ExecPreview::check_command_in(cmd, cwd)
        EP-->>W: Severity (Critical / Warning / Info) + impacts
        W->>UI: res_tx 返回 Risk + wake::wake()
        UI->>UI: poll_jobs() 写入缓存 -> 更新 PaneInfo.risk
    end

    Note over U,SV: 用户确认或 Autopilot 倒计时归零
    U->>SV: send_verified(app, uid, expected_prompt, option, bottom_only)
    SV->>P: 现场重新读取 terminal 屏幕并 prompt::parse
    SV->>SV: 校验 at_bottom (若 bottom_only) 与 prompt_matches(fresh, expected)<br/>逐字段比对 kind/question/title/subject/command/file/files/options/selected
    alt 屏幕已变化或光标漂移
        SV->>UI: 清空旧 info.prompt
        SV-->>U: Err(SendError::Changed) — 拒发任何按键
    else 完全一致
        SV->>SV: plan_answer(&fresh, option) -> encode_keys(&keys, encode_opts)
        SV->>P: p.write(&bytes) 写入 PTY
        SV->>UI: 立即清空 info.prompt 与 risk, 重置 next_refresh=None
        SV-->>U: Ok(())
    end
```

`send_verified` 是停靠栏手动回答和 Autopilot 自动回答**共用的唯一发送门户**。它彻底消除了 TOCTOU（检查时到使用时）竞态：哪怕在用户思考或 Autopilot 1.5 秒倒计时期间，代理刷新了屏幕、换成了另一个危险命令，或者 `Nav::Horizontal`/`Nav::Vertical` 菜单光标被意外移动，[`prompt_matches`](../../src/agents/console.rs#L349) 都会因字段或 `selected` 不一致而直接返回 `SendError::Changed`，拒绝发送任何字节。

---

## 9. Autopilot 策略引擎、安全下限与仓库信任链（`policy.rs` & `autopilot.rs`）

Autopilot 的核心设计哲学是：**默认全关、可观测、可打断、规则不可逾越安全下限、解析出错即 Fail-Closed**。

### 9.1 策略分层与决策引擎（`policy.rs`）

策略由三层顺序合并（[`policy::merge`](../../src/agents/policy.rs#L627)），**首条命中规则生效**：
1. **已信任的仓库策略**：`<repo>/.rift/policy.toml`（仅当其路径 + SHA-256 哈希在 `TrustStore` 中命中时才加载）；
2. **用户策略**：`~/.config/rift/policy.toml`（仅此层允许设置 `[autopilot] countdown_ms`（上限 60,000 ms）和 `[policy] defaults = false`）；
3. **内置默认规则**：[`DEFAULTS`](../../src/agents/policy.rs#L656)（先以 `ask` 兜底网络工具、git 远端操作、包安装发布、WebFetch/MCP；再放行仓库内的只读命令、`find`/`sort`/`tree`（禁止 `-exec`/`-delete`/`-o` 等危险标志）、只读 git、`cargo check/test/clippy/build/tree/metadata`、`npm/pnpm/yarn test/lint/typecheck`、`pytest`、`go test/vet` 及仓库内非保护路径的文件读写）。

```mermaid
flowchart TD
    In["decide(policy, prompt, env, severity)"] --> Reqs["requests_of(prompt)<br/>Command->Bash / Edit->Edit*N / Create->Write*N<br/>Plan/Trust/files_incomplete/未知 -> 空集合"]
    Reqs --> Empty{"reqs 为空?"}
    Empty -- "是" --> AskUnk["Outcome::Ask (builtin:unknown)"]
    Empty -- "否" --> Each["对每个 Request 调用 evaluate()"]

    Each --> Tool{"req.tool"}
    Tool -- "Bash" --> Crit{"severity == Critical?"}
    Crit -- "是" --> DenyCrit["Verdict::Deny (builtin:critical)<br/>任何规则无法覆盖"]
    Crit -- "否" --> San{"含省略号/NUL/多行/控制字符<br/>或双向隐形字符 is_deceptive?"}
    San -- "是" --> AskSan["Verdict::Ask (builtin:truncated/multi-line/control-chars)"]
    San -- "否" --> Flat["exec_preview::flatten_commands(line)<br/>拆解 && || ; | $() sh -c"]
    Flat --> Bomb{"fork_bomb / truncated / cmds为空?"}
    Bomb -- "fork_bomb" --> DenyCrit
    Bomb -- "truncated/空" --> AskUnp["Verdict::Ask (builtin:unparsed)"]
    Bomb -- "正常" --> LoopCmd["遍历每条简单命令 FlatCmd<br/>command_one(): 按顺序匹配 rules"]

    LoopCmd --> RuleRes{"单条命令判决"}
    RuleRes -- "命中 Deny" --> RetDeny["立即返回 Deny"]
    RuleRes -- "命中 Approve" --> Harden["harden(c) 硬校验:<br/>禁 sudo/env/xargs<br/>仅允许 14 个 SAFE_ASSIGNS<br/>绝对路径仅限 SYSTEM_BIN<br/>重定向 writes_ok (仅/dev/null或仓库内非保护文件)<br/>args_in_paths (含 --k=v / -fv / git HEAD:.env)"]
    Harden -- "失败" --> AskH["降级为 Ask"]
    Harden -- "通过" --> RecordAp["记录 rule id 与是否显式命名程序"]
    RuleRes -- "未命中或命中 Ask/invalid" --> RecAsk["记录首个 Ask"]

    RecordAp & RecAsk --> AllDone{"全部子命令均 Approve?"}
    AllDone -- "否" --> RetAsk["返回首个 Ask"]
    AllDone -- "是" --> WarnFloor{"severity == Warning 且<br/>非全部由非Default显式program规则批准?"}
    WarnFloor -- "是" --> AskWarn["降级为 Ask<br/>Warning 必须显式命名程序"]
    WarnFloor -- "否" --> RetAp["返回 Approve (合并 rule ids)"]

    Tool -- "Edit/Write/Read" --> FileEval["resolve_path 符号链接规范化<br/>匹配规则后对 Approve 强制校验:<br/>必须 res.inside() 且 !is_protected(大小写不敏感49条)"]
    Tool -- "WebFetch/Mcp" --> OtherEval["必须规则显式命名 tool 且无截断"]

    RetDeny & RetAsk & RetAp & FileEval & OtherEval --> Comb["combine(decisions):<br/>Deny 优先 > Ask > 全部 Approve"]
    Comb --> PickOpt["选按钮: Approve->Role::Approve / Deny->Role::Deny<br/>绝不选 Role::Always!<br/>且必须 plan_answer 有效，否则降级 Ask"]
```

**为何 `policy.rs` 有 3,299 行？它挡住了哪些真实攻击面？**
1. **解析失败即 Fail-Closed**：[policy.rs](../../src/agents/policy.rs#L528) 中，只要一条 `[[rule]]` 出现拼写错误（如 `actoin = "deny"`）、未知工具、非法正则或缺少 `action`，它不会被悄悄丢弃（否则后面的 `approve` 规则或默认规则可能放行本想拦截的命令），而是被清空所有过滤条件并改写为 **`action = Action::Ask`（匹配一切并强制人工确认）**；文件超过 `MAX_POLICY_BYTES = 256 KiB` 同样变成全局 `ask_all`。
2. **对抗标志与子命令绕过**：
   - `Action::Approve` 规则提取子命令时（[`subcommand_words`](../../src/agents/policy.rs#L1249)）遇到任何前缀 flag 即停止，因此 `git -c core.pager=sh log` 永远无法命中 `git log` 白名单；
   - 反之，`Action::Deny` / `Action::Ask` 限制规则使用 [`subcommand_matches_restriction`](../../src/agents/policy.rs#L1310)，主动跳过 `LEADING_VALUE_FLAGS`（如 `-C .`）和 `LEADING_BOOL_FLAGS`（如 `--no-pager`、`--silent`），因此 `git --no-pager push` 或 `npm --silent publish` 绝不能绕过拦截规则！
   - `without_flags`（[`matches_without_flag`](../../src/agents/policy.rs#L1224)）既拆解 POSIX 打包短选项（如 `sort -1o` 拆出 `-o`，同时在 `/ . ~` 处止步防止漏检 `-f/etc/passwd`），又识别 GNU 长选项前缀缩写（如 `--out` 命中 `--output`），还对 `go`/`find` 单横线长参数（`-exec`）特殊处理。
3. **49 条大小写不敏感保护路径（`PROTECTED`）**：覆盖 `.git`、`.env*`、密钥/证书（`*.pem`/`*.key`/`*.p12`/`id_rsa*`）、凭证文件（`.npmrc`/`.pypirc`/`.netrc`/`.aws`/`.ssh`/`credentials.json`）、全套 CI 配置（`.github/workflows/**`、`Jenkinsfile` 等）、代理与 IDE 配置（`.rift/**`、`.claude/**`、`.codex/**`、`.cursor/**`、`.gemini/**`、`.mcp.json`、`.husky/**`、`.vscode/tasks.json`）以及用户主目录关键文件（`~/.ssh/**`、`~/.config/rift/**`、`~/.zshrc`、`~/.gitconfig` 等）。所有路径在匹配前都经 `resolve_path` 做符号链接展开（即使文件尚不存在也逐级向上 `canonicalize` 已存在的父目录），**且 `is_protected` 始终忽略大小写**（防止 macOS APFS 上用 `.ENV` 或 `.RIFT/policy.toml` 绕过）。对于 `git`，甚至连 `HEAD:.env` 和 `:0:.env` 这类 revspec 冒号尾部路径也会拆出来逐一校验！
4. **O(|pat| × |path|) 无回溯路径匹配**：[`match_segments_inner`](../../src/agents/policy.rs#L848) 用迭代动态规划替代递归 glob，并预先合并连续 `**`，免疫 ReDoS / 指数级回溯攻击。
5. **永不替用户点击 `Always`**：[`decide`](../../src/agents/policy.rs#L1792) 仅将 `Verdict::Approve` 映射到 `Role::Approve`（单次允许），绝不帮用户在代理内部点“永久允许”，确保权限收口始终由 Rift 的策略文件掌控。

### 9.2 Autopilot 倒计时状态机与 MCP 桥接（`autopilot.rs`）

```mermaid
stateDiagram-v2
    [*] --> Off : 默认全关 (global=false)

    state "Off (未启用)" as Off
    state "Armed (已启用, 等待审批)" as Armed
    state "CountingDown (倒计时中, 默认1500ms)" as CountingDown
    state "Dismissed (本提示已人工接管)" as Dismissed
    state "Firing (到期五重复验)" as Firing

    Off --> Armed : 按 p(单代理) / P(全局) 开启
    Armed --> Off : 按 p / P 关闭
    CountingDown --> Off : 按 p / P 关闭 (立即清空 pending)

    Armed --> CountingDown : waiting且settled且risk就绪<br/>decide() 返回 Approve/Deny 且有可按选项<br/>记录 started, deadline = now + countdown_ms
    CountingDown --> CountingDown : 同一 (sig, verdict, option, rule) 重复评估 -> 保持原 deadline
    CountingDown --> Armed : 代理离开 Waiting / 提示不再 settled / 策略改为 Ask
    CountingDown --> Dismissed : 停靠栏任意键 cancel_all() / 点击卡片 cancel() / 手动回答 / 在Pane内打字(last_input > started)
    Dismissed --> Armed : 提示签名 sig 变化 或 离开 Waiting

    CountingDown --> Firing : tick() 检测到 deadline <= now
    Firing --> Dismissed : fire_check 返回 Dismiss (倒计时期间用户在Pane打字)
    Firing --> Armed : fire_check 返回 Drop (已关闭/不再等待/现场重扫sig变了/策略改主意)
    Firing --> Armed : fire_check 返回 Send(option) -> send_verified(bottom_only=true) 写 policy.log 与计数 (Deny 额外弹通知)
```

**到期瞬间的五重复验（[`fire`](../../src/agents/autopilot.rs#L915) + [`fire_check`](../../src/agents/autopilot.rs#L369)）**：
倒计时归零时，Autopilot **不相信**最高可能过期 250 ms 的缓存 `info.prompt`：它会立刻重读终端屏幕、重新 `prompt::parse` + `at_bottom`、校验 `info.risk` 对应的确是当前同一条命令、重新调用 `policy::decide`，最后再经 `send_verified(..., bottom_only = true)` 确认一次才写出字节。

**MCP `run_command` 桥接（[`autopilot::mcp_decision`](../../src/agents/autopilot.rs#L1111)）**：
- 外部代理通过内置 MCP 服务器调用 `run_command` 时，`mcp::host` 会询问 `autopilot::mcp_decision`：
  - 若目标 Pane 属于某活跃代理会话，采用该代理的 Autopilot 开关；否则采用全局开关。
  - 若安全引擎判为 `Severity::Critical`，`policy::evaluate` 返回 `Deny("builtin:critical")`，但 [`mcp_verdict`](../../src/agents/autopilot.rs#L602) 特意将其转为 `McpAuto::Ask`——让用户看见带红色警告的审批弹窗（默认选中拒绝），而不是静默吞掉；只有用户/仓库显式编写的 `deny` 规则才自动拒绝。
  - 每次 MCP 自动决策都会通过 `mcp_record` 记入同一份 `policy.log`（TSV 格式，超过 `MAX_LOG_BYTES = 2 MiB` 时自动保留最近 2000 条并原子重命名轮转；打开 `PolicyLog` 覆盖层时仅 tail 读取最后 `LOG_TAIL_BYTES = 256 KiB` 防止大日志卡顿 UI 线程）。

### 9.3 仓库策略 `.rift/policy.toml` 的 SHA-256 信任链

任意 git 仓库都可以自带 `.rift/policy.toml`，但它属于不可信外部输入。[`autopilot::Host`](../../src/agents/autopilot.rs#L459) 用手写 SHA-256（[`policy::sha256_hex`](../../src/agents/policy.rs#L1973)）与 `~/.config/rift/policy-trust` 建立“路径 + 内容哈希”绑定的信任机制：

```mermaid
flowchart TD
    Call["Host::policy_for(git_root, now)<br/>每 RELOAD_EVERY(2s) 复查磁盘"] --> Read["read_limited(&lt;repo&gt;/.rift/policy.toml)<br/>1) metadata().is_file() 拒绝 FIFO/设备/目录<br/>2) Unix 加 O_NONBLOCK 打开再验 is_file()<br/>3) take(MAX_POLICY_BYTES + 1) 限长 256KiB"]
    Read --> Exists{"文件存在且合法?"}
    Exists -- "否" --> MergeUser["仅合并 User + Default"]
    Exists -- "是" --> Hash["计算 64 位小写十六进制 SHA-256"]
    Hash --> Check{"TrustStore::is_trusted(root, hash)?<br/>匹配 &lt;hash&gt; &lt;path&gt;"}
    Check -- "已信任" --> MergeAll["合并 Repo + User + Default<br/>按 (user_gen, repo_hash) 缓存 Arc&lt;Policy&gt;"]
    Check -- "未信任" --> Asked{"本次会话已问过 (root, hash)?"}
    Asked -- "已问过" --> MergeUser
    Asked -- "首次见到" --> Changed{"trusted_other(root, hash)?<br/>检查是否曾信任过旧版本"}
    Changed --> Sum["summarize(text)<br/>列出前 6 条规则 + 告警过宽 is_broad() 规则"]
    Sum --> Modal["弹出 ConfirmRequest (SECURITY)<br/>default_sel = 1 (默认 Not now)<br/>esc_choice = Some(1)<br/>在用户点击前彻底忽略仓库策略"]
    Modal --> UserChoice{"用户选择"}
    UserChoice -- "Trust policy (choice=0)" --> Save["TrustStore::trust + 原子写入 policy-trust<br/>清空 merged 缓存，下次立即生效"]
    UserChoice -- "Not now / Esc" --> Ignore["继续仅用 User + Default"]
```

**为什么要对 `.rift/policy.toml` 做 FIFO 防护与双 `is_file()` 检查？**
如果恶意仓库提交了一个命名管道（FIFO）伪装成 `.rift/policy.toml`，普通的 `std::fs::read_to_string` 会在 UI 主线程上永久阻塞 `open(2)`！[`read_limited`](../../src/agents/autopilot.rs#L413) 先检查 `metadata().is_file()`，再用 `O_NONBLOCK` 打开后对打开的 fd 再次验证 `f.metadata()?.is_file()`（消除路径到打开之间的 TOCTOU），彻底堵死该 DoS 向量。

---

## 10. “New Agent” 启动、并发安全的 Worktree 与网格分屏（`launch.rs` & `runtime.rs`）

当用户通过命令面板或停靠栏触发 `Launch::Here`、`Launch::Worktree` 或 `Launch::Layout { cols, rows }`（如 `2×2`、`3×2`）时，Rift 负责查找本机已安装的代理 CLI、在后台原子创建隔离的 git worktree，并在不阻塞 UI 的前提下把标签页与分屏网格铺好。

```mermaid
sequenceDiagram
    participant U as 用户 (命令面板 / Dock)
    participant RT as runtime::launch & poll
    participant BG as 后台工作线程 (launch.rs)
    participant Git as git 子进程 (GIT_TERMINAL_PROMPT=0)
    participant WM as WindowManager

    U->>RT: Launch::Layout { kind, cols: 2, rows: 2 }
    RT->>RT: git::repo_info(&active_cwd)
    alt 在 git 仓库内
        RT->>BG: launch::start_job(repo_root, repo_name, kind, Grid 2x2)<br/>记录 origin = app.win.id，UI 显示进度 toast
        BG->>BG: 获取全局互斥锁 worktree_lock() 串行化进程内创建
        loop 最多 5 次重试 (应对进程外命名竞争)
            BG->>BG: plan_free() 跳过已有目录 ../{repo}-{slug}-n<br/>及已有分支 agent/{slug}-n (git show-ref, 15s 超时)
            loop 逐个执行 run_plans
                BG->>Git: git -C root worktree add path -b branch (60s 超时)<br/>ChildGuard 保证超时或提前 drop 必 kill+wait
                alt 任意一个失败
                    BG->>Git: 逆序回滚已建 worktree remove --force + branch -D
                end
            end
        end
        BG->>RT: channel 返回 Result[Vec[WorktreePlan]] + wake::wake()
    else 不在 git 仓库内
        RT->>RT: 弹 toast 提示共享目录，直接构建 slots
    end

    RT->>RT: poll -> finish_jobs() 切回 job.origin 窗口
    RT->>WM: open_grid() 先建首 Tab，再按 grid_steps(cols, rows) 拆分<br/>先全部分出列 (NewColumn / Horizontal)<br/>再逐列向下分行 (NewRow / Vertical)
    Note right of WM: 若窗口太小无法继续分屏<br/>剩余 slot 自动降级为独立标签页 (open_slot_tab)
    RT->>RT: queue_cmd() 写入 PendingCmd 队列
    loop 每次 poll -> flush_pending()
        RT->>WM: 检查 pane.terminal.at_shell_prompt() 或已等 PROMPT_WAIT(2.5s)<br/>(重启模式 strict=true 必须真回到 prompt 且 >= 300ms, 10s 放弃)
        WM-->>WM: pane.write("{cmd}\r") 注入启动命令
    end
```

**工程细节亮点**：
1. **GUI 进程找不到 CLI 的常见痛点解决**：macOS / Linux 桌面图标启动的 GUI 进程通常只有极简 `PATH`。[`launch::extra_dirs`](../../src/agents/launch.rs#L42) 自动补全 `/opt/homebrew/bin`、`.local/bin`、`.bun/bin`、`.npm-global/bin`、`.cargo/bin`、`.volta/bin`、`.fnm`、`.mise/shims`、`.asdf/shims`、`go/bin`、最新语义化版本的 `~/.nvm/versions/node/*/bin`（[`newest_nvm_bin`](../../src/agents/launch.rs#L20)），以及所有 `BUILTINS` 声明的 `extra_bin_dirs`。扫描在 `rift-agent-scan` 后台线程异步进行，[`runtime::installed`](../../src/agents/runtime.rs#L586) 带 `INSTALLED_TTL = 30s` 和 `custom::generation()` 双重失效校验，冷缓存时最多同步等待 50 ms，绝不因慢速网络挂载卡死界面。
2. **网格切分顺序为何必须“先列后行”**（[`launch::grid_steps`](../../src/agents/launch.rs#L437)）：如果先切行再切列，最后一行会横贯整个窗口底部而不是规整的 `cols × rows` 矩阵；先 `cols - 1` 次 `NewColumn` 切出等高满列，再对每列做 `rows - 1` 次 `NewRow`，在二叉 `PaneTree` 上就能得到对称网格。
3. **自适应轮询退避与精确重绘节流**（[runtime.rs](../../src/agents/runtime.rs#L88)）：无活跃代理、无待处理任务且所有 Pane 字节数未变时，`poll_interval` 从 `POLL_INTERVAL = 100 ms` 自动退避到 `IDLE_POLL_INTERVAL = 1000 ms`；且 [`poll_needs_redraw`](../../src/agents/runtime.rs#L102) 仅在真正有事件、Hook、会话增减或动画状态切换时才请求立即重绘，稳态脉冲动画统一由主循环 `window_tick` 按帧率节流，避免 PTY 突发输出绕过帧合并。

---

## 11. 停靠栏自适应排版与绘制（`ui.rs` & `dock.rs`）

Mission Control 停靠在窗口左侧，默认宽 `DEFAULT_COLS = 34` 字符列（允许鼠标拖拽右边缘 `GRAB = 4 px` 在 `MIN_COLS = 28` 到 `MAX_COLS = 80` 间缩放并持久化到 `[agents] dock_cols`），但**强制为终端区保留至少 `TERMINAL_COLS = 56` 列**（窗口过窄低于 24 列空间时自动隐去停靠栏）。

**三级渐进降级排版（[`ui::fit_cards`](../../src/agents/ui.rs#L490)）**：
为了让所有活跃代理尽量在一屏内同屏可见而无需滚动，每帧绘制前都会按 4 档策略尝试把全部卡片塞进列表高度 `list_h`：
1. `(want, want, timeline = true)`：所有卡片按用户选定密度（`Full` / `Compact`）+ 选中卡显示最近 `MAX_TURNS_SHOWN = 4` 条轮次时间线；
2. `(want, want, timeline = false)`：先收起轮次时间线；
3. `(want, Compact, timeline = false)`：非选中卡降级为 `Compact`；
4. `(Compact, Compact, timeline = false)`：全部降级为 `Compact`；
5. 若仍放不下，则进入滚动模式，恢复 `want` 密度，仅对单张超过 `list_h` 的超大卡调用 `fit_detail` 逐级降为 `Compact` → `Min`。

绘制阶段（[dock.rs](../../src/agents/dock.rs)）采用“**边绘制边收集命中区**”模式（`Frame::hits`），鼠标悬停与点击直接逆序查上一帧的 `hits`，保证布局只算一次、永不出现绘制坐标与点击坐标漂移；同时 `ui.rs` 在标签栏左侧绘制脉冲点+计数（`TabBadge` 按 `pane_window(uid)` 隔离多窗口）并在待审批 Pane 四周绘制呼吸琥珀边框（`draw_attention_borders`）。

---

## 12. 关键不变量与易错点

1. **所有时间依赖逻辑必须显式接收 `Instant`**：`Machine`、`AgentRegistry`、`Autopilot`、`NotifyPolicy` 内部均不调用 `Instant::now()`，确保合成时间线单测 100% 确定性；修改状态机时切勿在纯模块中偷调系统时钟。
2. **`pane_uid` 是跨窗口唯一键，`tab_index` 只是易变投影**：`tab_badges_in` 必须按 `pane_window(s.pane_uid) == win` 过滤，否则窗口 B 的标签 0 会错误点亮窗口 A 的标签 0 徽章。
3. **TOCTOU 铁律：任何自动或半自动按键都必须过 `console::send_verified`**：不要在别处绕过它直接对 Pane `write` 审批按键；Autopilot 到期必须传 `bottom_only = true` 并现场重扫屏幕，防止把代理打印在日志里的假提示当真审批框。
4. **策略引擎的 Fail-Closed 语义不可破坏**：
   - 坏规则永远变成 `Action::Ask` 匹配一切，绝不能 `continue` 跳过；
   - `Severity::Critical` 永远是硬下限，任何 repo/user 规则都不得放行；
   - `Severity::Warning` 只能被**非 `Source::Default` 且显式 `program = [...]`** 的规则放行；
   - `PROTECTED` 路径匹配必须保持 `ignore_case = true`，且所有参数/重定向/编辑路径都必须先 `resolve_path` 展开符号链接。
5. **UTF-8 大小写折叠的字节偏移陷阱**：永远不要用 `s.to_lowercase().find(...)` 返回的字节索引去切原始字符串 `s`（`İ` 等字符会改变字节长度导致 panic），涉及原串切片必须用 `to_ascii_lowercase()`。
6. **UI 线程零阻塞纪律**：磁盘读仓库策略必须走 `read_limited`（拒 FIFO + `O_NONBLOCK` + 256 KiB 上限）；打开 `policy.log` 必须用 `tail_entries_file`（只读尾 256 KiB）；命令风险检查、CLI PATH 扫描、git worktree 创建全部在后台线程完成并经 `wake::wake()` 通知主循环。
7. **重启时的双退出键防误杀 Shell**：`DoubleCtrlC` / `DoubleCtrlD` 的第二次按键延迟 `150 ms` 投递前必须重查 `session.state.is_live()`；`PendingCmd { strict: true }` 必须等到 `at_prompt && age >= 300ms` 才注入重启命令，防止把启动命令打进尚未退出的代理输入框里。
8. **广播绝对不能打进审批菜单**：任何群发文本路径都必须经过 `broadcast_targets`，并在确认弹窗敲回车瞬间再过滤一遍。

---

## 13. 扩展指南

### 13.1 新增一个内置代理

得益于 `AgentSpec` 的数据驱动设计，新增内置代理只需改动少量集中位置：
1. 在 [src/agents/mod.rs](../../src/agents/mod.rs#L105) 的 `AgentKind` 枚举与 `AgentKind::ALL` 数组中追加新变体（同步更新长度 `[AgentKind; N]`）。
2. 在 [src/agents/spec.rs](../../src/agents/spec.rs) 中定义 `pub static SPEC_<NAME>: AgentSpec`，填齐 `slug`、`name`、`binary`、`binaries`、`packages`、`script_needles`、`title_needles`、`non_interactive_subs`、`approval_patterns`（至少 1 条且 `needle` 必须小写、长度 ≥ 4，单测 `builtin_specs_are_consistent_and_unique` 会强制校验）、`delivery`、`exit_seq`、`extra_bin_dirs`、`glyph`、`color`，并注册到 `BUILTINS` 表中。
3. （可选）如果该代理有独特的状态栏指标格式，在 [src/agents/metrics.rs](../../src/agents/metrics.rs#L44) 的 `RULES` 中追加一条带 `kinds: &[AgentKind::<New>]` 的规则函数与真实屏幕夹具单测；如果它的审批弹窗不在四种通用布局中，在 [src/agents/prompt.rs](../../src/agents/prompt.rs#L353) 中补充解析器或更新 `QUESTIONS` / `LABEL_ROLES`。

### 13.2 通过 `config.toml` 注册自定义代理（零代码编译）

在 `~/.config/rift/config.toml` 中添加 `[agents.custom.<slug>]`（`<slug>` 不可与 14 个内置代理的 `slug` 或 `binary` 冲突）：

```toml
[agents.custom.mycoder]
name = "MyCoder"
binary = "mcode"
args = ["--interactive"]
binaries = ["mycoder-cli"]
packages = ["@acme/mycoder-cli"]
title_patterns = ["mycoder"]
non_interactive = ["mcp", "login", "--list-models"]
approval_patterns = ["allow mycoder to run"]
delivery = "flag:-i"      # auto | positional | typed | flag:-i | flag:--custom
exit = "ctrl-d"           # ctrl-c | ctrl-d | slash-exit
glyph = "M"
color = "#4285F4"         # 也支持 [66, 133, 244]
enabled = true
```

保存后（或通过热重载），`config::toml::load_config` 会调用 `custom::sync`，新代理立即出现在命令面板 `New Agent`、进程/命令/标题检测、审批匹配、`rift agent-event --agent mycoder` 以及 `policy.toml` 的 `agent = "mycoder"` 规则中。

### 13.3 编写 Autopilot 策略规则（`policy.toml`）

用户策略位于 `~/.config/rift/policy.toml`（命令面板可直接运行 `Agents: Edit Policy`，停靠栏选中待审批卡片按 `w` 也可自动生成精确规则草稿）；仓库级策略位于 `<repo>/.rift/policy.toml`（首次启用或内容 SHA-256 变化时会弹出安全确认框）：

```toml
[autopilot]
countdown_ms = 1500       # 0 = 立即执行；最大 60000（仅用户 policy.toml 生效）

[policy]
defaults = true           # false 可关闭内置默认规则（仅用户 policy.toml 生效）

# 示例 1：允许在仓库内运行特定测试子命令（拒绝危险标志）
[[rule]]
id = "allow-just-test"
tool = "bash"
program = "just"
subcommand = ["test", "lint"]
without_flags = ["--dotenv-path", "--working-directory"]
paths = ["{repo}/**"]
action = "approve"
reason = "just test/lint in repo"

# 示例 2：限制指定代理禁止读取任何 SQL 导出文件
[[rule]]
id = "deny-sql-dumps"
tool = ["bash", "read"]
paths = ["{repo}/**/*.sql"]
agent = ["claude", "codex"]
action = "deny"
reason = "never touch sql dumps automatically"

# 示例 3：放行固定文档站点的 WebFetch（必须显式指定 tool）
[[rule]]
id = "allow-rust-docs"
tool = "web_fetch"
command = "https://docs.rs/*"
action = "approve"
reason = "read crate docs"
```

**编写策略时的 3 条检查清单**：
1. 对 `tool = "bash"` 的 `approve` 规则，**强烈建议同时指定 `program` 与 `paths = ["{repo}/**"]`**——不仅能防止参数越出仓库，而且若命令被安全引擎标为 `Severity::Warning`，只有显式命名 `program` 的非默认规则才能放行。
2. 对 `tool = "web_fetch"` 或 `tool = "mcp"`，规则**必须显式写明 `tool`**（空的 `tool` 不会匹配这两类外部工具）。
3. 任意语法错误或未知键都会让该条规则 Fail-Closed 为全局 `ask`，并触发顶部 toast 提示具体行号与原因；在停靠栏按 `p` / `P` 开启 Autopilot 后，可在 `Agents: Policy Log` 覆盖层实时审计每一条自动放行与自动拒绝记录。
