<div align="center">

<img src="assets/icon.png" alt="Rift logo" width="112" height="112">

# Rift

**基于 Rust 与 `wgpu` 构建的 GPU 优先、AI 原生赛博朋克终端工作台**

亚毫秒级 `wgpu` 硬件渲染 · 零空闲唤醒 PTY 引擎 · 14 款编程智能体总控台 · 纯 Rust `russh` SSH · 16 MiB 结构共享终端时间旅行 · 完整 CJK/IME · 32 项非阻塞内置开发者工具

**[English](./README.md) | [简体中文](./README_CN.md)** · **[🌐 在线官网与文档](https://overkazaf.github.io/rift/)** · **[架构深潜文档](./ARCHITECTURE.md)** · **[版本下载](https://github.com/overkazaf/rift/releases)**

[![Stars](https://img.shields.io/github/stars/overkazaf/rift?style=flat-square&color=ff2ebe)](https://github.com/overkazaf/rift/stargazers)
[![Rust](https://img.shields.io/badge/Rust-stable-00e5ff?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Renderer](https://img.shields.io/badge/渲染引擎-wgpu_GPU_优先-7a86ff?style=flat-square)](#性能与-gpu-渲染架构)
[![Coding Agents](https://img.shields.io/badge/编程智能体-14_内置_%2B_自定义-10a37f?style=flat-square)](#14-款-ai-编程智能体总控台)
[![Dev Tools](https://img.shields.io/badge/开发者工具-32_异步非阻塞-00f0a0?style=flat-square)](#全部-32-项内置开发者工具表)
[![Platform](https://img.shields.io/badge/平台-macOS_%7C_Linux-5865f2?style=flat-square)](#快速上手与安装)
[![License: MIT](https://img.shields.io/badge/开源协议-MIT-ff2ebe?style=flat-square)](LICENSE)
[![Ko-fi](https://img.shields.io/badge/赞助支持-Ko--fi-ff5e5b?style=flat-square&logo=ko-fi&logoColor=white)](https://ko-fi.com/john5555555555)

<br>

<img src="docs/screenshots/hero.png" alt="Rift 终端工作台：wgpu 渲染、OSC 133 命令块、行内 AI 修复建议与停靠式 AI 对话侧栏" width="920">

</div>

---

## 为什么选择 Rift

现代研发流程既需要 **Ghostty / WezTerm 级别的原生 GPU 极速渲染**，也需要 **Warp 级别的结构化块与 AI 协同体验**——但绝不应绑定云端账号、强制登录或后台采集遥测数据。Rift（约 13.9 万行纯 Rust 代码，编译为单一原生可执行文件）将两者融为一体：

- **GPU 优先、亚毫秒级 `wgpu` 渲染管线：** 默认开启 `default = ["gpu"]`（macOS Metal、Linux Vulkan/DX12），具备零纹纹理上传（Zero-Upload）纯终端快速路径、跨窗口共享 `SharedGpuDevice`、垂直滚动行槽位复用，以及无 GPU 环境下的 `softbuffer` CPU 自动回退。在 `120×40` 视口下实测单次按键帧耗时仅 **0.2 ms**。
- **零空闲唤醒（Zero-Idle-Wakeup）终端内核：** 基于自管道（Self-Pipe）`poll(-1)` 的事件驱动 PTY 读取器在静默时实现 **0 次/秒空闲唤醒**；配合无分支 `u64` SWAR ASCII 快速扫描、行内 SGR 解析、非活动标签页惰性重排（Lazy Reflow）及启动期 `RLIMIT_NOFILE` 自动扩容。
- **14 款 AI 编程智能体总控台（Mission Control + 自定义 TOML）：** 原生纳管 `Claude Code`、`Codex`、`Gemini CLI`、**`Antigravity (agy)`**、**`pi`**、`opencode`、`Aider`、`Cursor CLI`、`Goose`、`Amp`、`Droid`、`Kiro CLI`、`Copilot CLI`、`Qwen Code` 及任意 `[agents.custom.<slug>]` CLI——支持跨窗格一键审批、Best-of-N Git Worktree 并行竞速、持久化任务队列与安全策略驱动的 Autopilot。
- **纯 Rust SSH、终端时间旅行与原生 CJK/IME：** 内置纯 Rust `russh` SSH2 客户端（支持 `SSH_AUTH_SOCK` 与默认失败关闭的 OpenSSH `known_hosts` 校验）；**TimeWarp**（`Cmd+Shift+Z`）通过 FNV-1a 行哈希与 `Arc<[Cell]>` 结构共享在 **16 MiB** 内存硬上限内实现秒级屏幕历史回溯；全链路原生支持中文/日文/韩文 IME 行内预编辑、分词下划线与双宽字符单元格精确对齐。
- **32 项非阻塞开发者工具与本地优先安全体系：** 所有外部面板（Git、Docker、CI/CD、端口监控、进程树、网络监控、系统信息、HUD、文件管理器）均通过独立 Unix 进程组（`bg_cmd.rs`）异步执行，绝不卡死 UI。零账号、零遥测，内置 7 阶段线性时间敏感凭据脱敏、`0600` UID 校验的 `rift mcp` 服务，以及 **Preview-Then-Accept** 高危命令拦截门禁。

---

## 系统架构全景

Rift 由 234 个 Rust 源文件（约 13.9 万行）构建而成。详细子系统剖析与交互式架构图请参阅 [`ARCHITECTURE.md`](./ARCHITECTURE.md) 与 [`docs/architecture/`](./docs/architecture/)。

```mermaid
flowchart TD
    subgraph Inputs["输入与会话源"]
        PTY["自管道本地 PTY (src/pty.rs) — 0 空闲唤醒/秒"]
        SSH["纯 Rust SSH2 客户端 (russh · SSH_AUTH_SOCK + known_hosts)"]
        HOOK["智能体生命周期钩子 (rift agent-event · $RIFT_PANE_ID)"]
        MCP_IN["外部编程代理接入 (rift mcp · 0600 Unix Socket + UID 校验)"]
    end

    subgraph Core["终端解析与安全治理核心"]
        VT["VT 状态机 + SWAR u64 ASCII 与行内 SGR 快速路径"]
        BLK["OSC 133/633 语义命令块 (零 rc 侵入 zsh/bash/fish 注入)"]
        TW["16 MiB 结构共享 TimeWarp (FNV-1a 行哈希 + Arc 驻留池)"]
        GUARD["ExecPreview 两阶段 Shell AST 拦截器 + 7 阶段敏感信息脱敏"]
    end

    subgraph Workbenches["AI 工作台、14 智能体总控与 32 项异步工具"]
        MC["14 款内置智能体总控 + Custom TOML + Autopilot 策略引擎"]
        WF["Git Worktree 多代理工作流 (Best-of-N 竞速 · 写审循环 · 任务队列)"]
        AI["本地优先 AI 助手 (停靠对话 · Cmd+K · 行内修复 · # 自然语言 · BYOK / Ollama)"]
        BG["进程组隔离 BgTask 调度器 -> 32 项非阻塞开发者工具"]
        WEB["内嵌 wry WebView 浏览器 + Wasmtime 燃料计量插件沙盒"]
    end

    subgraph Render["GPU 优先渲染引擎 (src/renderer/)"]
        WGPU["跨窗口 SharedGpuDevice wgpu 管线 (零上传快速路径 · 6 款着色器)"]
        CPU["脏区追踪 softbuffer CPU 回退 + CJK/IME 字体塑形 (rustybuzz)"]
    end

    PTY --> VT
    SSH --> VT
    HOOK --> MC
    MCP_IN --> GUARD
    VT --> BLK
    VT --> TW
    BLK --> GUARD
    GUARD --> MC
    GUARD --> AI
    MC --> WF
    VT --> WGPU
    BLK --> WGPU
    BG --> WGPU
    WEB --> WGPU
    WGPU -. "无 GPU 自动回退" .-> CPU
```

---

## 横向对比矩阵

| 能力维度 | **Rift** | Ghostty | WezTerm | Warp |
|---|---|---|---|---|
| **开源协议** | ✅ MIT | ✅ MIT | ✅ MIT | ❌ 闭源商业 |
| **原生实现语言** | ✅ Rust | ✅ Zig | ✅ Rust | ✅ Rust |
| **GPU 硬件渲染** | ✅ 默认 `wgpu` + CPU 自动回退 | ✅ Metal / OpenGL | ✅ `wgpu` / OpenGL | ✅ Metal / `wgpu` |
| **零账号 / 零遥测** | ✅ 100% 本地优先 | ✅ | ✅ | ❌ AI 功能需登录 |
| **AI 编程智能体总控台** | ✅ **内置 14 款 + 自定义 TOML** | ❌ | ❌ | ◐ 仅限自有 Agent |
| **多代理 Git Worktree 工作流** | ✅ **Best-of-N 竞速、写审循环、任务队列** | ❌ | ❌ | ❌ |
| **OSC 133 语义命令块** | ✅ 零配置文件侵入自动注入 | ◐ Shell 集成 | ◐ 语义分区 | ✅ |
| **内置 AI（对话 / `# 自然语言` / 自动修复）** | ✅ BYOK（DeepSeek/OpenAI/GLM）+ **离线 Ollama** | ❌ | ❌ | ✅ 绑定云端 |
| **高危命令回车前拦截** | ✅ **Preview-Then-Accept**（语法树 + 影响探测） | ❌ | ◐ 仅粘贴告警 | ❌ |
| **内置纯 Rust SSH 客户端** | ✅ `russh` + `known_hosts` + 隧道监控 | ❌ 调用外部 `ssh` | ✅ 内置 `libssh` | ◐ 外部 SSH 包装 |
| **终端时间旅行（`TimeWarp`）** | ✅ **16 MiB 结构共享屏幕历史回放** | ❌ | ❌ | ❌ |
| **CJK / 行内 IME 预编辑与双宽对齐** | ✅ 分词下划线 + 单元格级软换行正则 | ✅ | ✅ | ◐ |
| **内置异步开发工具与浏览器** | ✅ **32 项非阻塞工具 + WebView + MCP** | ❌ | ❌ | ❌ |
| **屏幕特效 / 着色器** | ✅ 内置 6 种（CRT、故障、霓虹、矩阵雨等） | ✅ 自定义 GLSL 着色器 | ❌ | ❌ |
| **支持平台** | macOS, Linux | macOS, Linux | macOS, Linux, Windows | macOS, Linux, Windows |

<sub>✅ 完整内置 · ◐ 部分支持或依赖外部 · ❌ 未内置（基于 2026 年公开文档对比）。</sub>

---

## 性能与 GPU 渲染架构

Rift 默认通过 `wgpu` 驱动 GPU 渲染（macOS Metal、Linux Vulkan/DX12）；当编译时传入 `--no-default-features` 或配置 `renderer = "cpu"` 时，无缝切换至脏矩形追踪的 `softbuffer` CPU 渲染路径。

| 终端网格规模 | 像素分辨率 | 单键上屏帧耗时 | 滚动帧耗时（3 行） | 全屏重绘耗时 |
|---|---|---:|---:|---:|
| **`120 × 40`** | `1200 × 720` | **0.2 ms** | **0.5 ms** | **2.1 ms** |
| **`200 × 60`** | `2000 × 1080` | **1.1 ms** | **1.6 ms** | **5.4 ms** |
| **`400 × 100`** | `4000 × 1800` | **4.1 ms** | **7.3 ms** | **16.5 ms** |

- **零上传纯终端快速路径（Zero-Upload Fast Path）：** 当顶栏与浮层未发生变化时，直接通过 GPU 实例化（Instanced Quads）提交字形与色块，跳过 CPU 帧缓冲比对与纹理上传。
- **跨窗口共享 `SharedGpuDevice`：** 进程内所有窗口共享同一 `wgpu` 设备、队列、采样器与管线，结合有界双代 `FxHash` 字形缓存与后台回退字体预热，彻底消除首字卡顿。
- **零空闲唤醒 PTY 与 SWAR 快速解析：** `src/pty.rs` 使用 `poll(-1)` + 关闭自管道实现静默 **0 次/秒唤醒**；`u64` SWAR 批量扫描让连续 ASCII 日志洪流直接写入网格行。

---

## 14 款 AI 编程智能体总控台

在任意分屏窗格中启动编程代理，Rift 会自动通过进程树、启动参数、脚本路径或窗口标题识别代理类型，跨窗口实时汇总 Token 消耗、费用指标与权限审批请求，无需切换窗格即可一键响应。

<div align="center">
<img src="docs/screenshots/mission-control.png" alt="Agent Mission Control 总控台：同时监控 Claude Code 高危命令审批、Antigravity (agy) 运行状态与 pi 实时 Token/成本指标" width="900">
</div>

### 内置 14 款一等公民编程智能体（`src/agents/spec.rs`）

| # | 智能体 | Slug | 可执行名 | 提示词投递方式 | 优雅重启序列 | 核心特性 |
|---:|---|---|---|---|---|---|
| 1 | **Claude Code** | `claude` | `claude` | 位置参数 | `DoubleCtrlC` | 原生 Hooks（`UserPromptSubmit`/`Notification`/`Stop`）、OSC 9 与费用解析 |
| 2 | **Codex** | `codex` | `codex` | 位置参数 | `DoubleCtrlC` | `notify` JSON 钩子、`Token usage` 底栏统计与审批菜单识别 |
| 3 | **Gemini CLI** | `gemini` | `gemini` | `-i` 参数 | `DoubleCtrlC` | `✦ Gemini` 标题识别、`-i` 交互式工作流投递与操作审批解析 |
| 4 | **Antigravity (`agy`)** | `agy` | `agy` | `-i` 参数 | **`DoubleCtrlD`** | `-i` 交互投递、`DoubleCtrlD` 干净重启、驼峰 `hookEventName` 生命周期钩子与日志自动归因 |
| 5 | **`pi`** | `pi` | `pi` | 位置参数 | `DoubleCtrlC` | `π - ` 标题与盲文 `Working...` 状态追踪，实时提取 `↑in ↓out $cost pct%/ctx` 底栏指标 |
| 6 | **opencode** | `opencode` | `opencode` | 位置参数 | `DoubleCtrlC` | `oc \| ` 标题识别、`Allow once / Allow always` 权限提示解析 |
| 7 | **Aider** | `aider` | `aider` | TUI 键入 | `DoubleCtrlC` | 同时识别独立二进制与 `python -m aider`，自动解析发送/接收 Token 成本 |
| 8 | **Cursor CLI** | `cursor` | `cursor-agent` | 位置参数 | `DoubleCtrlC` | `~/.cursor/bin` 自动发现、`Run (once)` 与白名单确认解析 |
| 9 | **Goose** | `goose` | `goose` | 自动探测 | `DoubleCtrlC` | `goose session` 标题识别、工具审批提取、`~/.local/share/goose/bin` 检索 |
| 10 | **Amp** | `amp` | `amp` | 自动探测 | `DoubleCtrlC` | `@sourcegraph/amp` 包与 `amp - ` 标题识别、工具调用确认 |
| 11 | **Droid** | `droid` | `droid` | 自动探测 | `DoubleCtrlC` | `@factory/cli` 与 `Factory Droid` 识别、`~/.factory/bin` 自动发现 |
| 12 | **Kiro CLI** | `kiro` | `kiro-cli` | 自动探测 | `DoubleCtrlC` | `kiro-cli` / `kiro` 识别、工具信任与执行审批匹配 |
| 13 | **Copilot CLI** | `copilot` | `copilot` | 自动探测 | `DoubleCtrlC` | `@github/copilot` 会话检测与命令行执行确认纳管 |
| 14 | **Qwen Code** | `qwen` | `qwen` | `-i` 参数 | `DoubleCtrlC` | `@qwen-code/qwen-code` 识别、`-i` 交互式工作流与多代理竞速支持 |

> **10 行 TOML 接入任意自定义 Agent（`[agents.custom.<slug>]`）：** 在 `~/.config/rift/config.toml` 中声明内部或第三方 CLI，即可获得与内置代理完全一致的总控台卡片、Git Worktree 编排、Autopilot 与 `rift agent-event` 支持。

### 多代理 Git Worktree 竞速工作流与 Autopilot 策略引擎

| | |
|---|---|
| **Best-of-N 并行竞速与对比合并：** 在隔离的 Git Worktree 中同时让 2–4 款智能体（如 Claude、Codex、`agy`、`pi`）解决同一任务，后台自动跑单测，并排对比修改文件数、Diff、测试通过率、耗时与费用（`m` 一键合并优胜方案，`d`/`D` 清理分支，`a` 请 AI 评审）。 | <img src="docs/screenshots/workflow-compare.png" alt="Best-of-4 多智能体竞速对比视图" width="440"> |
| **持久化任务队列（`t`）与写审循环：** 为每个代理预排多条后续指令，代理空闲后经可取消的 3 秒倒计时自动派发（跨重启持久化于 `session.json`）；内置 **Write & Review**（双代理写审闭环）与 **Fix Failing Tests**（自动喂入报错修复至测试全绿）。 | <img src="docs/screenshots/workflow-queue.png" alt="单代理持久化任务队列浮层" width="440"> |

<div align="center">
<img src="docs/screenshots/autopilot.png" alt="Autopilot 倒计时自动审批与策略审计日志" width="860">
</div>

- **硬安全边界（Hard Safety Boundary）：** Autopilot 默认关闭（`p` 单代理开启 / `P` 全局开启）。即使开启，**高危破坏性命令**（系统路径 `rm -rf`、`curl | sh`、`dd`、Fork 炸弹）及受保护路径（`.git/**`、`.env*`、`~/.ssh/**`、`.rift/**`）也**绝不会被自动放行**。

---

## 纯 Rust SSH、终端时间旅行与 CJK 极致体验

- **纯 Rust 原生 SSH2 客户端（`src/network/ssh/`，`Cmd+Shift+S`）：** 基于 `russh` + 单线程 Tokio 构建，无需外部 `ssh` 程序即可将远程连接挂载为同构 `PtyKind::Ssh` 窗格。支持 `SSH_AUTH_SOCK` Agent 认证、私钥回退、密码内存零化、流控背压，以及默认失败关闭的 OpenSSH `~/.ssh/known_hosts` 校验（支持 `|1|` HMAC-SHA1 哈希主机、通配符、`!否定`、`@revoked` 与 `0700`/`0600` 原子写入）。
- **16 MiB 结构共享终端时间旅行（`TimeWarp`，`Cmd+Shift+Z`）：** 对终端每一行计算 64 位 FNV-1a 哈希并在 `Arc<[Cell]>` 池中去重共享，未改动行零拷贝复用，通过 `OnceLock` 按需懒物化历史帧，在严格 **16 MiB** 内存上限内实现丝滑的屏幕时光倒流；同时配备 UTF-8 分片安全的 **Asciinema v2** 录制器（`Cmd+Shift+R`）与 8 个零 Shell 风险（`PtyKind::Inert`）内置交互式教程（`rift --demo list`）。
- **原生 CJK / IME 行内预编辑与双宽字符精度：** 在终端主网格、正则搜索栏、内置浏览器地址栏及总控台回复框中均支持中文/日文/韩文行内预编辑（Preedit）、分词子句下划线与光标实时锚定；搜索与正则实验台直接工作在**宽字符单元格坐标系**并自动拼接软换行逻辑行，配合 CJK + Nerd Font + Powerline 自动字体回退。

| | |
|---|---|
| **OSC 133 命令块（`Cmd+Shift+↑/↓`）：** 零 `.zshrc`/`.bashrc` 修改自动注入 zsh/bash/fish 钩子，提供退出码色条、耗时标签、折叠与悬停工具栏。 | <img src="docs/screenshots/blocks.png" alt="OSC 133 命令块与退出码色条" width="440"> |
| **Preview-Then-Accept 高危命令门禁：** 两阶段 Shell 语法树剥壳（穿透 16 层 `sudo`/`env`/`sh -c`/`xargs`）+ 120ms 预算影响评估，`Critical` 级命令须手动输入 `yes` 方可执行。 | <img src="docs/screenshots/preview-accept.png" alt="Preview-Then-Accept 高危命令拦截弹窗" width="440"> |
| **单元格级正则搜索（`Cmd+F`）：** 内置零 ReDoS 风险的有界 Thompson NFA 正则虚拟机，支持 `Aa` 大小写、`.*` 正则开关与 O(log M) 视口二分切片。 | <img src="docs/screenshots/search-regex.png" alt="回滚区正则搜索高亮" width="440"> |
| **实时同步偏好设置（`Cmd+,`）与递归分屏（`Cmd+D`）：** Look / Term / FX / AI / Keys / About 六栏实时生效，软链安全原子写回 `config.toml`，并置顶渲染分级 Toast。 | <img src="docs/screenshots/preferences.png" alt="实时偏好设置面板与置顶 Toast" width="440"> |

---

## 本地优先 AI 工作台与加固版 MCP 服务

| | |
|---|---|
| **停靠式流式 AI 对话（`Cmd+Shift+A`）：** 支持 DeepSeek、OpenAI 兼容接口、智谱 GLM，或通过 **Ollama 100% 离线本地运行**。 | <img src="docs/screenshots/ai-chat.png" alt="停靠式流式 AI 对话侧栏" width="420"> |
| **上下文追问（`Cmd+K`）与行内自动修复（`Tab`）：** 选中任意输出或命令块直接提问；命令执行失败时自动在提示符上方给出修复建议（`Tab` 填入，`Esc` 忽略）。 | <img src="docs/screenshots/fix-suggestion.png" alt="命令失败后的行内 AI 修复建议条" width="420"> |
| **中英双语 `# 自然语言` 转命令：** 输入 `# 找出占空间最大的10个文件` 或英文意图并回车，生成的命令会安全填入提示符供审阅，**绝不自动执行**。 | <img src="docs/screenshots/nl-command.png" alt="# 自然语言转 Shell 命令" width="420"> |
| **内嵌浏览器（`Cmd+Shift+B`）与 6 款赛博着色器（`Ctrl+Shift+1…6`）：** 停靠式 `wry` WebView 文档预览 + CRT、故障、霓虹、矩阵雨、琥珀、全息 6 款特效与 10 套主题。 | <img src="docs/screenshots/effects-crt.png" alt="CRT 屏幕着色器特效" width="420"> |

### 加固版 MCP 服务器（`rift mcp`）

通过 `0600` 权限、双向 Peer UID 校验、20 req/s 限流且默认强制 7 阶段脱敏的 Unix Socket（`~/.config/rift/mcp.sock`），将实时终端状态安全暴露给外部 Agent：

```bash
claude mcp add rift -- rift mcp
```

- **内置工具与资源：** `list_panes`、`read_pane`、`list_blocks`、`read_block`、`search_scrollback`、`run_command`（默认焦点在 **Deny** 的窗格内审批 + `ExecPreview` 双重门禁），以及 `rift://pane/{id}/screen` 与 `rift://pane/{id}/blocks`。

---

## 全部 32 项内置开发者工具表

所有外部探测工具均构建在 **进程组超时后台执行器（`src/tools/bg_cmd.rs`）** 之上——独立 `process_group(0)` 运行、2 MiB stdout / 64 KiB stderr 双管道并发排空、单飞代际去重，超时或关闭面板时执行 `SIGHUP → 200ms → SIGKILL` 全树清理，确保主线程零卡顿。

| # | 类别 | 工具名称 | 触发方式 / 快捷键（macOS / Linux） | 源码模块与技术实现要点 |
|---:|---|---|---|---|
| 1 | **运维与系统观测** | **Git 面板（Git Panel）** | `Cmd+Shift+G` / `Ctrl+Shift+G` | `tools/git_panel.rs` — 跟随活动窗格 CWD，异步展示分支、暂存变更与提交日志（5s 超时） |
| 2 | **运维与系统观测** | **Docker 面板** | `Cmd+Shift+O` / `Ctrl+Shift+O` | `tools/docker_panel.rs` — 异步列出容器与镜像并支持启停/重启操作（8s 超时） |
| 3 | **运维与系统观测** | **CI/CD 流水线面板** | `Cmd+Shift+I` / `Ctrl+Shift+I` | `tools/cicd.rs` — 调用 `gh` / `glab` 异步拉取 GitHub Actions / GitLab CI 状态（10s 超时） |
| 4 | **运维与系统观测** | **实时系统 HUD** | `Cmd+Shift+H` / `Ctrl+Shift+H` | `tools/hud.rs` — 2 秒周期非阻塞采样 CPU/内存/负载/磁盘/Git/运行时间与 40 点火花线 |
| 5 | **运维与系统观测** | **端口监控台（Port Dashboard）** | 命令面板（`Port Dashboard`） | `tools/port_dashboard.rs` — `lsof` / `ss` 扫描监听端口、定位 PID 并支持面板内安全 `SIGTERM` |
| 6 | **运维与系统观测** | **进程树（Process Tree）** | 命令面板（`Process Tree`） | `tools/process_tree.rs` — 异步抓取进程层级并围绕当前窗格 `shell_pid` 高亮显示 |
| 7 | **运维与系统观测** | **网络监控（Network Monitor）** | 命令面板（`Network Monitor`） | `tools/network_monitor.rs` — 非阻塞拉取本机活跃套接字与远端连接状态表 |
| 8 | **运维与系统观测** | **系统环境信息（System Info）** | 命令面板（`System Info`） | `tools/system_info.rs` — 采集 OS、内核、硬件与本地开发工具链版本概览 |
| 9 | **运维与系统观测** | **SSH 管理器与隧道视图** | `Cmd+Shift+S` / `Ctrl+Shift+S` | `network/ssh/` + `tools/ssh_tunnel.rs` — 主机管理、`russh` 原生连接与本机 `ssh LISTEN` 隧道扫描 |
| 10 | **运维与系统观测** | **异步文件管理器** | `Cmd+Shift+E` / `Ctrl+Shift+E` | `tools/file_manager.rs` — 绑定活动窗格 CWD 的非阻塞目录浏览与自动转义路径插入 |
| 11 | **安全与隐私门禁** | **Preview-Then-Accept** | 按下回车或重跑命令时自动介入 | `tools/exec_preview/` — 16 层外壳剥离 Shell 解析器 + 120ms 实时文件数/Git 影响评估 |
| 12 | **安全与隐私门禁** | **7 阶段敏感凭据脱敏** | `Cmd+Shift+M` / `Ctrl+Shift+M` | `tools/secret_mask.rs` — 线性时间脱敏私钥、URL 密码、请求头、Bearer、15 类敏感键、25 类前缀与 JWT |
| 13 | **安全与隐私门禁** | **私有轮转审计日志** | `Cmd+Shift+U` / `Ctrl+Shift+U` | `tools/audit.rs` — `0600` 权限记录去 ANSI 且脱敏的命令与输出，满 10 MiB 自动轮转 |
| 14 | **安全与隐私门禁** | **智能安全 URL 识别** | `Cmd+Click` / `open <url>` | `tools/url_detect.rs` — 支持括号配对与中文标点断句，强制 `http`/`https` 协议白名单 |
| 15 | **检索与 Shell 增强** | **全局命令面板** | `Cmd+Shift+P` (`Cmd+P`) / `Ctrl+Shift+P` | `tools/command_palette.rs` — DP 全局最优模糊对齐 + 3 天半衰期 Frecency + 9 种参数化指令 |
| 16 | **检索与 Shell 增强** | **回滚区正则搜索** | `Cmd+F` / `Ctrl+Shift+F` | `tools/search.rs` — 软换行拼接 + CJK 单元格映射 + 零回溯卡死的 Thompson NFA 正则引擎 |
| 17 | **检索与 Shell 增强** | **跨 Shell 历史搜索** | `Cmd+Y` / `Ctrl+Alt+R` | `tools/history.rs` — 异步解析 Bash、Fish 与原始字节级 Zsh `unmetafy`（`0x83 ^ 0x20`）历史 |
| 18 | **检索与 Shell 增强** | **OSC 133 语义命令块** | `Cmd+Shift+↑/↓` / `Ctrl+Shift+↑/↓` | `tools/blocks.rs` + `cmd_timer.rs` — 提示符/输入/输出精确边界、退出码色条、计时与折叠 |
| 19 | **检索与 Shell 增强** | **代码片段库（Snippets）** | 命令面板 | `tools/snippet.rs` — 常用命令模板管理与检索，`0600` 原子持久化 |
| 20 | **检索与 Shell 增强** | **命令热力图与 Alias 建议** | `Cmd+Shift+Y` / `Ctrl+Shift+Y` | `tools/heatmap.rs` + `alias_suggest.rs` — 命令频次/时段分布热力图及高频长命令别名推荐 |
| 21 | **时间回溯与录制** | **TimeWarp 屏幕时间旅行** | `Cmd+Shift+Z` / `Ctrl+Shift+Z` | `tools/timewarp.rs` — FNV-1a 行哈希 + `Arc<[Cell]>` 结构共享快照池（硬上限 16 MiB） |
| 22 | **时间回溯与录制** | **Asciinema v2 会话录制** | `Cmd+Shift+R` / `Ctrl+Shift+R` | `tools/recording.rs` — 多字节 UTF-8 跨块安全的 `.cast` 录制与回放（上限 100 MiB） |
| 23 | **时间回溯与录制** | **沙盒交互式教程播放器** | `rift --demo list` / `Help → Tutorials` | `tools/tutorial/` — 8 个内置动态键位感知教程，运行于零 Shell 触达的 `PtyKind::Inert` 沙盒 |
| 24 | **时间回溯与录制** | **原子会话状态持久化** | 自动生效（`restore_session = true`） | `tools/session.rs` — 多窗口/分屏比例/CWD/任务队列手写 JSON 序列化与软链安全 `fsync` 落盘 |
| 25 | **数据检视与协同** | **实时正则实验台** | `Cmd+Shift+X` / `Ctrl+Shift+X` | `tools/regex_playground.rs` — 交互式正则表达式测试面板，支持标志位切换与 CJK 对齐高亮 |
| 26 | **数据检视与协同** | **多窗格输出差异对比** | `Cmd+Shift+K` / `Ctrl+Shift+K` | `tools/compare.rs` + `diff.rs` — 并排对分屏输出进行行级 LCS 差异计算与高亮 |
| 27 | **数据检视与协同** | **代码变更检查点审查** | `Cmd+Shift+J` / `Ctrl+Shift+J` | `review/` — 按轮次记录 Git 工作树快照、查看统一 Diff 并支持一键回滚 Agent 修改 |
| 28 | **数据检视与协同** | **多窗格同步输入广播** | `Cmd+Alt+I` / `Ctrl+Alt+I` | `tools/sync_input.rs` — 将键盘输入与 IME 提交同步广播至当前标签页所有分屏窗格 |
| 29 | **数据检视与协同** | **行内图表、编解码与 Hex** | 自动识别 / 工具箱 | `tools/chart.rs` + `codec.rs` + `hex.rs` — 终端数值自动绘柱状图/火花线、Base64/URL/Hex 编解码与十六进制转储 |
| 30 | **AI 教练与外部集成** | **教学模式（Teaching Mode）** | `Cmd+Shift+L` / `Ctrl+Shift+L` | `tools/teaching.rs` — 提交命令时后台调用 LLM 拆解参数含义与执行原理 |
| 31 | **AI 教练与外部集成** | **报错/工具链感知与桌面通知** | 自动运行 | `tools/error_detect.rs` + `env_detect.rs` + `notify.rs` — 10 类报错零正则识别、项目工具链探测与后台长任务通知 |
| 32 | **AI 教练与外部集成** | **加固版 MCP 服务与活动审计** | `rift mcp` / `MCP Activity` | `mcp/` — Peer UID 认证的 `0600` Unix Socket MCP 桥接与实时调用审计视图 |

---

## 快速上手与安装

### 1. 下载预编译安装包或使用自升级

前往 [**GitHub Releases**](https://github.com/overkazaf/rift/releases) 下载预编译的 macOS `.dmg` 或 Linux 压缩包（仓库亦提供 Homebrew Cask 模板 `packaging/homebrew/rift.rb`）。安装后可随时通过内置 SHA-256 校验自升级：

```bash
rift upgrade           # 升级至最新 Release（自动校验 SHA-256）
rift upgrade --check   # 仅检查更新
rift upgrade --list    # 列出全部可用版本
```

### 2. 从源码编译（Stable Rust）

```bash
git clone https://github.com/overkazaf/rift.git
cd rift

# 推荐：默认编译（默认启用 wgpu GPU 硬件渲染）
cargo build --release
./target/release/rift

# 完整工作台编译：wgpu GPU + 内嵌 WebView 浏览器 + WASM 插件宿主
# （Linux 开启 webview 需安装 libwebkit2gtk-4.1-dev）
cargo build --release --features gpu,webview,plugins

# 纯 CPU 轻量编译（零 GPU 依赖，使用脏区追踪 softbuffer）
cargo build --release --no-default-features

# 打包并安装 macOS 原生应用包（生成 target/Rift.app 并安装至 /Applications/Rift.app）
./scripts/bundle_macos.sh --install
```

### 3. CLI 子命令与启动参数（`src/main.rs`）

```bash
rift                         # 启动 GPU 优先终端工作台
rift --config PATH           # 指定自定义 config.toml 配置文件路径
rift --list-keybindings      # 打印当前生效的完整快捷键映射表（含用户自定义覆盖）
rift --demo list             # 列出内置的 8 个交互式教程（blocks, splits, ai, palette, preview, agents, tabs, time-warp）
rift --demo agents           # 启动即进入沙盒交互式教程（亦支持传入外部 FILE.cast）
rift mcp                     # 启动 stdio <-> ~/.config/rift/mcp.sock MCP 协议桥接器
rift agent-event <state>     # 上报 Agent 钩子状态：working | waiting | done | idle | error [--agent <slug>] [--pane ID]
rift upgrade [VERSION]       # 自升级或回退至指定版本（SHA-256 校验）
rift --version               # 查看版本号（v0.5.0）
```

---

## 配置文件参考（`~/.config/rift/config.toml`）

在未配置 `[llm]` 或未通过首次云端授权弹窗（`[ai] consent = "cloud" | "local" | "declined"`）前，Rift 不会发起任何云端 AI 请求。所有配置保存均采用保留软链接与注释的 `0600` 临时文件 `fsync` + 原子 `rename`。

```toml
[general]
theme           = "rift-neon"   # rift-neon | catppuccin-mocha | hacker-green | dracula | nord | solarized-dark | tokyo-night | cyberpunk | gruvbox | monokai
renderer        = "auto"        # "auto" | "gpu" | "cpu"（可通过环境变量 RIFT_RENDERER=cpu|gpu|auto 覆盖）
font_ligatures  = true          # rustybuzz 连字塑形（GPU 模式下默认开启）
restore_session = true          # 启动时自动恢复窗口、标签页、分屏比例、工作目录与代理任务队列
copy_on_select  = false
scroll_on_input = true
check_updates   = false         # 可选开启每日静默更新检查

[llm]
provider = "openai"             # "openai"（支持 DeepSeek / OpenAI 等兼容接口） | "glm" | "ollama"
model    = "deepseek-chat"
api_url  = "https://api.deepseek.com"
# 省略 api_key 时自动从环境变量 $DEEPSEEK_API_KEY / $OPENAI_API_KEY / $ZHIPUAI_API_KEY 读取

# 或使用 Ollama 100% 本地离线运行：
# provider = "ollama"
# model    = "qwen2.5-coder:7b"
# api_url  = "http://127.0.0.1:11434"

[ai]
auto_fix = true                 # 命令返回非零退出码时显示 Tab 一键修复建议栏
nl_hash  = true                 # 在提示符输入 "# 自然语言" 回车后生成待审阅命令

[agents]
enabled       = true
notify        = true            # 后台智能体等待审批时发送系统通知与 Dock 角标
default_agent = "claude"        # claude | codex | gemini | agy | pi | opencode | aider | cursor | goose | amp | droid | kiro | copilot | qwen
dock_cols     = 40

[mcp]
enabled   = true
allow_run = "ask"               # "ask"（默认选中 Deny 的窗格内二次确认） | "never"

[security]
osc52 = "write-only"            # "write-only"（默认，限制 <=100 KB 并弹 Toast，禁止读取剪贴板） | "allow" | "deny"
```

---

## 键盘快捷键速查

遵循商业级 macOS 与 Linux 双平台键位规范（定义于 `src/app/keymap.rs`，Linux 下不抢占终端常用的裸 `Ctrl+C`/`Ctrl+R` 等组合键）。可在 `config.toml` 的 `[keybindings]` 中自由改键，或运行 `rift --list-keybindings` 查看。

| 类别 | 功能动作 | macOS | Linux |
|---|---|---|---|
| **核心高频** | 命令面板 / 偏好设置 | `Cmd+Shift+P` (`Cmd+P`) / `Cmd+,` | `Ctrl+Shift+P` (`Super+P`) / `Ctrl+Shift+,` |
| **核心高频** | 回滚区正则搜索（`Aa` / `.*`） / 历史搜索 | `Cmd+F` / `Cmd+Y` | `Ctrl+Shift+F` (`Super+F`) / `Ctrl+Alt+R` |
| **核心高频** | 复制 / 粘贴 / 字号缩放（`+`/`-`/`0`） | `Cmd+C` / `Cmd+V` / `Cmd+=/-/0` | `Ctrl+Shift+C` / `Ctrl+Shift+V` / `Ctrl+=/-/0` |
| **智能体与 AI** | Agent 总控台 / 跳转下一个待审批 Agent | `Cmd+Shift+;` / `Cmd+Shift+.` | `Ctrl+Shift+;` / `Ctrl+Shift+.` |
| **智能体与 AI** | 停靠 AI 对话 / 追问选中块 / 变更审查 | `Cmd+Shift+A` / `Cmd+K` / `Cmd+Shift+J` | `Ctrl+Shift+A` / — / `Ctrl+Shift+J` |
| **标签与分屏** | 新建标签 / 关闭标签 / 跳转标签 1–9 | `Cmd+T` / `Cmd+Shift+W` / `Cmd+1…9` | `Ctrl+Shift+T` / `Ctrl+Shift+W` / `Alt+1…9` |
| **标签与分屏** | 向右分屏 / 向下分屏 / 窗格最大化 / 均分 | `Cmd+D` / `Cmd+Shift+D` / `Cmd+Shift+Enter` / `Cmd+Ctrl+=` | `Super+D` / `Ctrl+Shift+D` / `Cmd+Shift+Enter` / `Cmd+Ctrl+=` |
| **命令块与工具** | 上一个 / 下一个命令块 | `Cmd+Shift+↑` / `Cmd+Shift+↓` | `Ctrl+Shift+↑` / `Ctrl+Shift+↓` |
| **命令块与工具** | 内嵌浏览器 / SSH / 系统 HUD / TimeWarp | `Cmd+Shift+B` / `S` / `H` / `Z` | `Ctrl+Shift+B` / `S` / `H` / `Z` |
| **命令块与工具** | Git / Docker / CI/CD / 文件管理器 | `Cmd+Shift+G` / `O` / `I` / `E` | `Ctrl+Shift+G` / `O` / `I` / `E` |
| **命令块与工具** | 录制 / 敏感信息遮罩 / 审计日志 / 输入广播 | `Cmd+Shift+R` / `M` / `U` / `Cmd+Alt+I` | `Ctrl+Shift+R` / `M` / `U` / `Ctrl+Alt+I` |
| **屏幕着色器** | CRT / 故障 / 霓虹 / 矩阵雨 / 琥珀 / 全息 / 关闭 | `Ctrl+Shift+1…6` · `Ctrl+Shift+0` | `Ctrl+Shift+1…6` · `Ctrl+Shift+0` |

---

## 相关生态项目（Related Ecosystem）

探索 [@overkazaf](https://github.com/overkazaf) 打造的开发者工具与逆向安全生态：

| 项目 | 简介 |
|---|---|
| [**`cap`**](https://github.com/overkazaf/cap) | **Capture · Analyze · Publish** —— 基于 Go + Wails/Svelte 的全平台 HTTP(S) MITM 抓包与 4 专家多智能体逆向工程工作台，支持 LLM 就绪 JSONL 导出、签名算法自动推断、5 语言代码生成与 Gateway Pro 服务化发布。 |
| [**`re-agent` (`0xAF-Re`)**](https://github.com/overkazaf/re-agent) | **可验证逆向工程与 CTF 智能体工作台** —— 支持 `planner`/`executor`/`researcher`/`auditor` 多角色模型路由、五道宿主防线、34 个内置纯 Go 逆向工具、30 项嵌入式技能与 3D WebGL 取证剧场。 |
| [**`VulnHunter4Ghidra`**](https://github.com/overkazaf/VulnHunter4Ghidra) | 融合 Ghidra High P-Code SSA 与 `angr` VEX/Z3 的二进制漏洞挖掘与污点分析工作台（支持交互式 GUI 与无头 SARIF 扫描）。 |
| [**`D810G`**](https://github.com/overkazaf/D810G) | 基于 96 条混合布尔算术（MBA）化简规则与 Z3 等价性证明的 Ghidra OLLVM 反混淆优化插件。 |

---

## 参与贡献与支持

欢迎提交 Issue 与 Pull Request！提交前请运行 `cargo build`（涉及浏览器或插件请加 `--features gpu,webview,plugins`）及 `cargo test`，UI 改动请附上截图。

如果 Rift 提升了你的终端与多智能体研发效率，欢迎点亮 [**★ GitHub Star**](https://github.com/overkazaf/rift) 或在 [**Ko-fi 上请作者喝杯咖啡**](https://ko-fi.com/john5555555555)。

## 开源协议

基于 [MIT License](./LICENSE) 开源 © [0xaf (@overkazaf)](https://github.com/overkazaf)。
