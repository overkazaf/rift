<div align="center">

<img src="assets/icon.png" alt="Rift logo" width="112" height="112">

# Rift

**The GPU-First, AI-Native Cyberpunk Terminal Workbench Built in Rust**

Sub-millisecond `wgpu` rendering · Zero-idle-wakeup PTY engine · 14-Agent Mission Control · Pure-Rust `russh` SSH · 16 MiB Structural-Sharing TimeWarp · Full CJK/IME · 32 Non-Blocking Developer Tools

**[English](./README.md) | [简体中文](./README_CN.md)** · **[🌐 Live Website & Docs](https://overkazaf.github.io/rift/)** · **[Architecture Deep Dive](./ARCHITECTURE.md)** · **[Releases](https://github.com/overkazaf/rift/releases)**

[![Stars](https://img.shields.io/github/stars/overkazaf/rift?style=flat-square&color=ff2ebe)](https://github.com/overkazaf/rift/stargazers)
[![Rust](https://img.shields.io/badge/Rust-stable-00e5ff?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Renderer](https://img.shields.io/badge/Renderer-wgpu_GPU--First-7a86ff?style=flat-square)](#performance--gpu-rendering)
[![Coding Agents](https://img.shields.io/badge/Coding_Agents-14_Built--in_%2B_Custom-10a37f?style=flat-square)](#mission-control-for-14-ai-coding-agents)
[![Dev Tools](https://img.shields.io/badge/Dev_Tools-32_Async-00f0a0?style=flat-square)](#all-32-built-in-developer-tools)
[![Platform](https://img.shields.io/badge/Platform-macOS_%7C_Linux-5865f2?style=flat-square)](#quickstart--installation)
[![License: MIT](https://img.shields.io/badge/License-MIT-ff2ebe?style=flat-square)](LICENSE)
[![Ko-fi](https://img.shields.io/badge/Support-Ko--fi-ff5e5b?style=flat-square&logo=ko-fi&logoColor=white)](https://ko-fi.com/john5555555555)

<br>

<img src="docs/screenshots/hero.png" alt="Rift terminal workbench with wgpu rendering, OSC 133 command blocks, inline AI fix suggestion, and docked AI chat sidebar" width="920">

</div>

---

## Why Rift

Modern terminal workflows demand both **Ghostty / WezTerm-class native rendering speed** and **Warp-class structured intelligence** — without cloud lock-in, mandatory accounts, or background telemetry. Rift (~139k LOC of Rust compiling into a single native binary) delivers both:

- **GPU-First, Sub-Millisecond `wgpu` Pipeline:** Enabled by default (`default = ["gpu"]`) over Metal (macOS) and Vulkan/DX12 (Linux) with a zero-upload terminal-only fast path, cross-window `SharedGpuDevice`, scroll-shift row-slot reuse, and automatic CPU `softbuffer` fallback. Achieves **0.2 ms** keystroke latency at `120×40`.
- **Zero-Idle-Wakeup Terminal Core:** Self-pipe `poll(-1)` PTY reader (**0 idle wakeups/sec**), SWAR `u64` branchless ASCII & inline SGR fastpaths, lazy inactive-tab reflow, and automatic `RLIMIT_NOFILE` scaling for multi-window agent grids.
- **Mission Control for 14 Coding Agents (+ Custom TOML):** First-class supervision for `Claude Code`, `Codex`, `Gemini CLI`, **`Antigravity (agy)`**, **`pi`**, `opencode`, `Aider`, `Cursor CLI`, `Goose`, `Amp`, `Droid`, `Kiro CLI`, `Copilot CLI`, `Qwen Code`, and any `[agents.custom.<slug>]` CLI — with inline risk-screened approvals, Best-of-N git worktree races, persistent task queues, and policy-gated Autopilot.
- **Pure-Rust SSH, Terminal Time-Travel & Full CJK/IME:** Native `russh` SSH2 client (`PtyKind::Ssh`) with `SSH_AUTH_SOCK` + fail-closed OpenSSH `known_hosts`; **TimeWarp** (`Cmd+Shift+Z`) instant screen rewind via FNV-1a row deduplication under a strict **16 MiB** ceiling; native inline CJK/IME preedit with clause underlines and double-width cell fidelity everywhere.
- **32 Non-Blocking Developer Tools & Local-First Security:** Every panel (Git, Docker, CI/CD, Ports, Process Tree, Network, System Info, HUD, File Manager) executes in an isolated Unix process group (`bg_cmd.rs`) with bounded timeouts. Zero telemetry, 7-stage linear secret redaction before any AI/MCP egress, hardened `0600` `rift mcp` server, and **Preview-Then-Accept** destructive command interception.

---

## System Architecture

~139k lines of Rust across 234 source files, engineered so slow shells, network mounts, or hung subprocesses never stall the UI frame loop. Deep subsystem specifications live in [`ARCHITECTURE.md`](./ARCHITECTURE.md) and [`docs/architecture/`](./docs/architecture/).

```mermaid
flowchart TD
    subgraph Inputs["Input & Session Sources"]
        PTY["Self-Pipe Local PTY (src/pty.rs) — 0 Idle Wakeups/s"]
        SSH["Pure-Rust SSH2 Client (russh · SSH_AUTH_SOCK + known_hosts)"]
        HOOK["Agent Hooks & CLI (rift agent-event · $RIFT_PANE_ID)"]
        MCP_IN["External Agents via Model Context Protocol (rift mcp · 0600 UID-verified)"]
    end

    subgraph Core["Terminal & Governance Core"]
        VT["VT Parser + SWAR u64 ASCII & Inline SGR Fastpaths"]
        BLK["OSC 133/633 Command Blocks (Zero-Touch zsh/bash/fish Hooks)"]
        TW["16 MiB Structural-Sharing TimeWarp (FNV-1a Arc Row Pool)"]
        GUARD["ExecPreview Two-Pass Shell AST Guard + 7-Stage Secret Redactor"]
    end

    subgraph Workbenches["AI, 14-Agent Mission Control & 32 Async Dev Tools"]
        MC["14-Agent Mission Control + Custom TOML + Autopilot Policy"]
        WF["Git Worktree Workflows (Best-of-N · Write & Review · Task Queue)"]
        AI["Local-First AI Workbench (Chat · Cmd+K · Auto-Fix · # NL · BYOK / Ollama)"]
        BG["PGID-Isolated BgTask Runner -> 32 Non-Blocking Dev Tools"]
        WEB["Docked wry WebView Browser + Wasmtime Fuel-Metered Plugins"]
    end

    subgraph Render["GPU-First Display Engine (src/renderer/)"]
        WGPU["SharedGpuDevice wgpu Pipeline (Zero-Upload Fast Path · 6 Shaders)"]
        CPU["Damage-Tracked softbuffer CPU Fallback + CJK/IME Shaping (rustybuzz)"]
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
    WGPU -. "Automatic Fallback" .-> CPU
```

---

## Feature Comparison

| Capability | **Rift** | Ghostty | WezTerm | Warp |
|---|---|---|---|---|
| **Open Source License** | ✅ MIT | ✅ MIT | ✅ MIT | ❌ Proprietary |
| **Implementation** | ✅ Rust | ✅ Zig | ✅ Rust | ✅ Rust |
| **GPU Rendering** | ✅ `wgpu` default + CPU fallback | ✅ Metal / OpenGL | ✅ `wgpu` / OpenGL | ✅ Metal / `wgpu` |
| **Zero Account / Zero Telemetry** | ✅ 100% local-first | ✅ | ✅ | ❌ Login required for AI |
| **AI Coding Agent Mission Control** | ✅ **14 built-in + custom TOML** | ❌ | ❌ | ◐ Warp-native agents only |
| **Multi-Agent Git Worktree Workflows** | ✅ **Best-of-N, Write & Review, Queue** | ❌ | ❌ | ❌ |
| **OSC 133 Command Blocks** | ✅ Zero-rc-touch hooks | ◐ Shell integration | ◐ Semantic zones | ✅ |
| **Built-In AI (`Chat` / `# NL` / Auto-Fix)** | ✅ BYOK (OpenAI/DeepSeek/GLM) + **Ollama** | ❌ | ❌ | ✅ Cloud-bound |
| **Destructive Command Guard** | ✅ **Preview-Then-Accept** (AST + impact scan) | ❌ | ◐ Paste warning only | ❌ |
| **Built-In Pure-Rust SSH Client** | ✅ `russh` + `known_hosts` + Tunnel Monitor | ❌ External `ssh` | ✅ Built-in `libssh` | ◐ SSH wrapper |
| **Terminal Time-Travel (`TimeWarp`)** | ✅ **16 MiB structural-sharing rewind** | ❌ | ❌ | ❌ |
| **CJK / Inline IME & Wide-Char Alignment** | ✅ Clause preedit + cell-coordinate regex | ✅ | ✅ | ◐ |
| **Built-In Async Dev Tools & Browser** | ✅ **32 non-blocking tools + WebView + MCP** | ❌ | ❌ | ❌ |
| **Screen Shaders / Effects** | ✅ 6 built-in (`CRT`, `Glitch`, `Neon`, `Matrix`…) | ✅ Custom GLSL shaders | ❌ | ❌ |
| **Platforms** | macOS, Linux | macOS, Linux | macOS, Linux, Windows | macOS, Linux, Windows |

<sub>✅ Full support · ◐ Partial / external · ❌ Not built-in. Evaluated against public documentation as of 2026.</sub>

---

## Performance & GPU Rendering

### GPU-First `wgpu` Pipeline (`default = ["gpu"]`)

Rift renders directly through `wgpu` (Metal on macOS, Vulkan/DX12 on Linux) and degrades gracefully to its damage-tracked `softbuffer` CPU renderer when `--no-default-features` is used or `renderer = "cpu"` is configured.

| Viewport | Pixel Resolution | Keystroke Frame | Scroll Frame (3 Lines) | Full Repaint |
|---|---|---:|---:|---:|
| **`120 × 40`** | `1200 × 720` | **0.2 ms** | **0.5 ms** | **2.1 ms** |
| **`200 × 60`** | `2000 × 1080` | **1.1 ms** | **1.6 ms** | **5.4 ms** |
| **`400 × 100`** | `4000 × 1800` | **4.1 ms** | **7.3 ms** | **16.5 ms** |

- **Zero-Upload Terminal Fast Path:** When overlays and chrome are static, Rift emits instanced glyph and cell quads straight to the GPU without CPU framebuffer diffing or texture re-uploads.
- **Process-Wide `SharedGpuDevice`:** Every OS window shares a single `wgpu` device, queue, sampler, and shader pipeline set, paired with bounded two-generation `FxHash` glyph/GID caches and background fallback-font prewarming.
- **Scroll-Shift Row Reuse & Lazy Reflow:** Vertical scrolling shifts GPU row slots in place; window resizes reflow the active tab immediately while deferring hidden tabs until focused.
- **Zero-Idle-Wakeup PTY & SWAR Fastpath:** Event-driven `poll(timeout = -1)` with a shutdown self-pipe burns **0 wakeups/sec** at idle, while branchless `u64` SWAR scanning writes contiguous ASCII and ground-state SGR sequences directly into grid rows.

---

## Mission Control for 14 AI Coding Agents

Run any coding agent in any pane. Rift detects it automatically (via command line, foreground process tree, script path, or OSC title), tracks token/cost telemetry and permission prompts across windows, and lets you approve, reply, broadcast, or compare diffs without leaving your current pane.

<div align="center">
<img src="docs/screenshots/mission-control.png" alt="Agent Mission Control dock showing Claude Code waiting on a RISKY approval, Antigravity (agy) working on gemini-2.5-pro, and pi finished with live token and cost metrics" width="900">
</div>

### 14 First-Class Built-In Agents (`src/agents/spec.rs`)

| # | Agent | Slug | Binary | Prompt Delivery | Clean Exit | Key Capabilities |
|---:|---|---|---|---|---|---|
| 1 | **Claude Code** | `claude` | `claude` | Positional | `DoubleCtrlC` | Lifecycle hooks (`UserPromptSubmit`/`Notification`/`Stop`), OSC 9, cost metrics |
| 2 | **Codex** | `codex` | `codex` | Positional | `DoubleCtrlC` | `notify` JSON hook, `Token usage` footer parser, approval menu detection |
| 3 | **Gemini CLI** | `gemini` | `gemini` | Flag (`-i`) | `DoubleCtrlC` | `✦ Gemini` title detection, interactive `-i` workflow delivery, approval parsing |
| 4 | **Antigravity (`agy`)** | `agy` | `agy` | Flag (`-i`) | **`DoubleCtrlD`** | Interactive `-i` delivery, `DoubleCtrlD` clean restart, camelCase `hookEventName` hooks & transcript attribution |
| 5 | **`pi`** | `pi` | `pi` | Positional | `DoubleCtrlC` | `π - ` / `pi - ` title match, braille `Working...` spinner, live `↑in ↓out $cost pct%/ctx` footer metrics |
| 6 | **opencode** | `opencode` | `opencode` | Positional | `DoubleCtrlC` | `oc \| ` title detection, `Allow once / Allow always` permission parser |
| 7 | **Aider** | `aider` | `aider` | Typed (TUI) | `DoubleCtrlC` | Standalone + `python -m aider` detection, `Tokens: sent/received` cost parser |
| 8 | **Cursor CLI** | `cursor` | `cursor-agent` | Positional | `DoubleCtrlC` | `Run (once)` & allowlist prompt parsing, `~/.cursor/bin` auto-discovery |
| 9 | **Goose** | `goose` | `goose` | Auto (`--help`) | `DoubleCtrlC` | `goose session` title detection, tool approval prompts, `~/.local/share/goose/bin` |
| 10 | **Amp** | `amp` | `amp` | Auto (`--help`) | `DoubleCtrlC` | `@sourcegraph/amp` package & `amp - ` title detection, tool-call approvals |
| 11 | **Droid** | `droid` | `droid` | Auto (`--help`) | `DoubleCtrlC` | `@factory/cli` & `Factory Droid` detection, `~/.factory/bin` discovery |
| 12 | **Kiro CLI** | `kiro` | `kiro-cli` | Auto (`--help`) | `DoubleCtrlC` | `kiro-cli` / `kiro` detection, tool trust & action approval prompts |
| 13 | **Copilot CLI** | `copilot` | `copilot` | Auto (`--help`) | `DoubleCtrlC` | `@github/copilot` package & title detection, tool execution confirmation |
| 14 | **Qwen Code** | `qwen` | `qwen` | Flag (`-i`) | `DoubleCtrlC` | `@qwen-code/qwen-code` package detection, interactive `-i` workflow delivery |

> **Extensible Custom Agents (`[agents.custom.<slug>]`):** Register any internal or third-party CLI agent in 10 lines of `~/.config/rift/config.toml` — compiling down to the exact same `AgentSpec` for Mission Control, Best-of-N worktrees, Autopilot, and `rift agent-event`.

### Multi-Agent Git Worktree Workflows & Autopilot

| | |
|---|---|
| **Best-of-N Worktree Races (`workflow`):** Race 2–4 agents (`claude`, `codex`, `agy`, `pi`, `qwen`…) in isolated git worktrees, execute your test suite in the background, and compare changed files, diffs, test pass/fail, duration, and cost side by side (`m` merge winner, `d`/`D` discard, `a` AI judge). | <img src="docs/screenshots/workflow-compare.png" alt="Best-of-4 workflow comparison across Claude Code, Codex, Antigravity (agy), and pi" width="440"> |
| **Persistent Task Queues (`t`) & Review Loops:** Queue follow-up tasks per agent (dispatched after a cancellable 3s idle countdown and persisted across restarts in `session.json`), or run automated **Write & Review** and **Fix Failing Tests** loops. | <img src="docs/screenshots/workflow-queue.png" alt="Per-agent Task Queue overlay for Antigravity (agy)" width="440"> |

<div align="center">
<img src="docs/screenshots/autopilot.png" alt="Opt-in Autopilot countdown and Policy Log across multiple coding agents" width="860">
</div>

- **Opt-In Autopilot & Hard Safety Boundary (`~/.config/rift/policy.toml`):** Auto-approves routine read/test/in-repo rules (`p` per agent, `P` global — off by default) after a cancellable countdown, logging every verdict to `~/.config/rift/policy.log`. **Critical commands** (`rm -rf` on system paths, `curl | sh`, `dd`, fork bombs) and protected paths (`.git/**`, `.env*`, `~/.ssh/**`, `.rift/**`) are **never** auto-approved.

---

## Pure-Rust SSH, Terminal Time-Travel & CJK Precision

- **Native Pure-Rust SSH2 (`src/network/ssh/`, `Cmd+Shift+S`):** Built directly on `russh` + Tokio (`PtyKind::Ssh`) with zero dependency on an external `ssh` binary. Supports `SSH_AUTH_SOCK` agent authentication, private key fallback, volatile password zeroization, non-blocking channel backpressure, and fail-closed OpenSSH `~/.ssh/known_hosts` verification (`|1|` HMAC-SHA1 hashed hosts, wildcards, `!negation`, `@revoked`, atomic `0700`/`0600` host-key learning).
- **16 MiB Structural-Sharing TimeWarp (`src/tools/timewarp.rs`, `Cmd+Shift+Z`):** Scrub backward through live terminal screen history instantly. Each row is hashed via 64-bit FNV-1a and deduplicated in an `Arc<[Cell]>` intern pool with `OnceLock` lazy frame materialization and O(1) memory accounting capped at **16 MiB**, complemented by **Asciinema v2** `.cast` recording (`Cmd+Shift+R`, 100 MiB cap) and 8 sandboxed interactive tutorials (`rift --demo list`).
- **First-Class CJK, IME & Multilingual Input:** Full inline IME preedit composition with clause underlines and live caret anchoring across the terminal grid, Regex Find bar, Browser URL bar, and Mission Control reply composers. Search (`search.rs`) and Regex Playground operate on **logical wide-character cell coordinates** across soft-wrapped lines (never breaking on multi-byte UTF-8 boundaries), backed by automatic CJK + Nerd Font + Powerline glyph fallback (`rustybuzz` + `fontdue`).

| | |
|---|---|
| **OSC 133 Command Blocks (`Cmd+Shift+↑/↓`):** Transparent zsh/bash/fish hooks (never modifying `.zshrc`/`.bashrc`) add exit-code gutters, duration chips, folding, AI explain, and safe rerun. | <img src="docs/screenshots/blocks.png" alt="Command blocks with green and red exit-code gutters" width="440"> |
| **Preview-Then-Accept (`ExecPreview`):** Two-pass shell AST parser & 120ms-budget impact scanner intercepts `rm -rf`, `curl \| sh`, `git reset --hard`, and SQL drops before `\r` hits the PTY (`Critical` requires typing `yes`). | <img src="docs/screenshots/preview-accept.png" alt="Preview-Then-Accept modal flagging a critical command" width="440"> |
| **Cell-Coordinate Regex Find (`Cmd+F`):** Bounded Thompson NFA regex engine (immune to ReDoS) with `Aa` & `.*` toggles and O(log M) viewport match slicing. | <img src="docs/screenshots/search-regex.png" alt="Regex Find bar matching across scrollback" width="440"> |
| **Live-Synced Preferences (`Cmd+,`) & Splits (`Cmd+D`):** Real-time Look, Term, FX, AI, Keys & About tabs with symlink-safe atomic `config.toml` saves, topmost severity Toasts, and recursive split panes. | <img src="docs/screenshots/preferences.png" alt="Live-synced Preferences panel and topmost Toast" width="440"> |

---

## Local-First AI Workbench & Hardened MCP Server

| | |
|---|---|
| **Docked Streaming AI Chat (`Cmd+Shift+A`):** Works with DeepSeek, OpenAI-compatible APIs, GLM, or **100% offline via Ollama**. | <img src="docs/screenshots/ai-chat.png" alt="Docked AI chat sidebar" width="420"> |
| **Contextual Ask (`Cmd+K`) & Inline Auto-Fix (`Tab`):** Ask AI directly on any selection or block; failed commands propose a 1-keystroke `Tab` repair at the prompt. | <img src="docs/screenshots/fix-suggestion.png" alt="Inline AI fix suggestion on failed cargo build" width="420"> |
| **Multilingual `# natural language` Prompt:** Type `# find the 10 largest files` or `# 找出占空间最大的10个文件` — Rift inserts the shell command into your prompt for review and **never auto-executes**. | <img src="docs/screenshots/nl-command.png" alt="Natural language # prompt translated into shell command" width="420"> |
| **Docked Browser (`Cmd+Shift+B`) & 6 Cyberpunk Shaders (`Ctrl+Shift+1…6`):** Embedded `wry` WebView panel + CRT, Glitch, Neon Glow, Matrix Rain, Amber, and Hologram GPU effects across 10 themes. | <img src="docs/screenshots/effects-crt.png" alt="CRT screen shader effect" width="420"> |

### Hardened Model Context Protocol Server (`rift mcp`)

Expose live terminal context safely to external coding agents over a `0600` peer-UID-verified Unix domain socket (`~/.config/rift/mcp.sock`, 20 req/s rate limit, mandatory 7-stage secret redaction):

```bash
claude mcp add rift -- rift mcp
```

- **MCP Tools & Resources:** `list_panes`, `read_pane`, `list_blocks`, `read_block`, `search_scrollback`, `run_command` (Deny-by-default pane confirmation + `ExecPreview` gate), plus `rift://pane/{id}/screen` and `rift://pane/{id}/blocks`.

---

## All 32 Built-In Developer Tools

Every external inspection tool runs asynchronously through Rift's **PGID-Timeout Background Runner (`src/tools/bg_cmd.rs`)** — isolated in its own Unix process group (`process_group(0)`), capped at 2 MiB stdout / 64 KiB stderr, deduplicated per generation, and cleanly reaped via `SIGHUP → 200ms → SIGKILL` on timeout or close.

| # | Category | Tool | Trigger / Shortcut (macOS / Linux) | Source Module & Technical Highlights |
|---:|---|---|---|---|
| 1 | **DevOps & System** | **Git Panel** | `Cmd+Shift+G` / `Ctrl+Shift+G` | `tools/git_panel.rs` — Live active-pane CWD branch, staged/unstaged diff stats & commit log (5s PGID timeout) |
| 2 | **DevOps & System** | **Docker Panel** | `Cmd+Shift+O` / `Ctrl+Shift+O` | `tools/docker_panel.rs` — Async container & image monitor with start/stop/restart actions (8s timeout) |
| 3 | **DevOps & System** | **CI/CD Panel** | `Cmd+Shift+I` / `Ctrl+Shift+I` | `tools/cicd.rs` — Live GitHub Actions (`gh`) & GitLab CI (`glab`) workflow run status (10s timeout) |
| 4 | **DevOps & System** | **Async System HUD** | `Cmd+Shift+H` / `Ctrl+Shift+H` | `tools/hud.rs` — 2s non-blocking CPU, RAM, load, disk, uptime & git strip with 40-point sparklines |
| 5 | **DevOps & System** | **Port Dashboard** | Command Palette (`Port Dashboard`) | `tools/port_dashboard.rs` — Listening TCP/UDP sockets (`lsof`/`ss`), PID owner & safe `SIGTERM` kill |
| 6 | **DevOps & System** | **Process Tree** | Command Palette (`Process Tree`) | `tools/process_tree.rs` — Process hierarchy anchored & highlighted around active pane `shell_pid` |
| 7 | **DevOps & System** | **Network Monitor** | Command Palette (`Network Monitor`) | `tools/network_monitor.rs` — Active socket and remote endpoint connection table |
| 8 | **DevOps & System** | **System Info** | Command Palette (`System Info`) | `tools/system_info.rs` — OS, kernel, CPU/GPU hardware & developer toolchain inspector |
| 9 | **DevOps & System** | **SSH Manager & Tunnel View** | `Cmd+Shift+S` / `Ctrl+Shift+S` | `network/ssh/` + `tools/ssh_tunnel.rs` — Saved hosts dialog, `russh` session launcher & `LISTEN` tunnel scanner |
| 10 | **DevOps & System** | **Async File Manager** | `Cmd+Shift+E` / `Ctrl+Shift+E` | `tools/file_manager.rs` — CWD-synced directory navigator with shell-escaped path insertion |
| 11 | **Safety & Privacy** | **Preview-Then-Accept** | Automatic on `Enter` & Rerun | `tools/exec_preview/` — 16-layer shell wrapper unwrapping (`sudo`/`env`/`sh -c`/`xargs`) + 120ms impact probe |
| 12 | **Safety & Privacy** | **7-Stage Secret Masking** | `Cmd+Shift+M` / `Ctrl+Shift+M` | `tools/secret_mask.rs` — Linear-time PEM, URL cred, Header, Bearer, 15 key names, 25 token prefixes & JWT redactor |
| 13 | **Safety & Privacy** | **Private Rotated Audit Log** | `Cmd+Shift+U` / `Ctrl+Shift+U` | `tools/audit.rs` — `0600` ANSI-stripped, secret-redacted `~/.config/rift/audit.log` with 10 MiB rotation |
| 14 | **Safety & Privacy** | **Smart URL Guard** | `Cmd+Click` / `open <url>` | `tools/url_detect.rs` — Balanced-parens & CJK-punctuation URL extractor with strict `http`/`https` allowlist |
| 15 | **Search & Shell** | **Command Palette** | `Cmd+Shift+P` (`Cmd+P`) / `Ctrl+Shift+P` | `tools/command_palette.rs` — DP optimal fuzzy alignment + 3-day half-life Frecency + 9 parameterized prefixes |
| 16 | **Search & Shell** | **Regex Scrollback Search** | `Cmd+F` / `Ctrl+Shift+F` | `tools/search.rs` — Soft-wrap CJK cell-coordinate search via bounded zero-ReDoS Thompson NFA (`MiniRegex`) |
| 17 | **Search & Shell** | **Smart Shell History** | `Cmd+Y` / `Ctrl+Alt+R` | `tools/history.rs` — Async cross-shell search with raw-byte Zsh `unmetafy` (`0x83 ^ 0x20`), Bash & Fish decoders |
| 18 | **Search & Shell** | **OSC 133 Command Blocks** | `Cmd+Shift+↑/↓` / `Ctrl+Shift+↑/↓` | `tools/blocks.rs` + `cmd_timer.rs` — Prompt/input/output state machine, exit gutters, duration chips & folding |
| 19 | **Search & Shell** | **Snippets Library** | Command Palette | `tools/snippet.rs` — Reusable parameterized command templates stored atomically (`0600`) |
| 20 | **Search & Shell** | **Command Heatmap & Alias Advisor** | `Cmd+Shift+Y` / `Ctrl+Shift+Y` | `tools/heatmap.rs` + `alias_suggest.rs` — Hour/frequency shell activity heatmap & automatic alias suggestions |
| 21 | **Time & Replay** | **TimeWarp Screen Rewind** | `Cmd+Shift+Z` / `Ctrl+Shift+Z` | `tools/timewarp.rs` — FNV-1a row deduplicated `Arc<[Cell]>` history browser under a hard 16 MiB cap |
| 22 | **Time & Replay** | **Asciinema v2 Recorder** | `Cmd+Shift+R` / `Ctrl+Shift+R` | `tools/recording.rs` — Split-UTF-8-safe `.cast` session recorder & player (`0700`/`0600`, 100 MiB ceiling) |
| 23 | **Time & Replay** | **Interactive Sandboxed Tutorials** | `rift --demo list` / `Help → Tutorials` | `tools/tutorial/` — 8 keymap-aware guided `.cast` walkthroughs inside zero-shell `PtyKind::Inert` worlds |
| 24 | **Time & Replay** | **Atomic Session Persistence** | Automatic (`restore_session = true`) | `tools/session.rs` — Multi-window/tab/split/CWD/queue JSON serializer with `fsync` + atomic symlink-safe rename |
| 25 | **Inspect & Collab** | **Regex Playground** | `Cmd+Shift+X` / `Ctrl+Shift+X` | `tools/regex_playground.rs` — Live regex debugger with flags, match highlights & CJK cell alignment |
| 26 | **Inspect & Collab** | **Compare Pane Output** | `Cmd+Shift+K` / `Ctrl+Shift+K` | `tools/compare.rs` + `diff.rs` — Side-by-side LCS line-diff overlay across split panes |
| 27 | **Inspect & Collab** | **Change Review Checkpoints** | `Cmd+Shift+J` / `Ctrl+Shift+J` | `review/` — Per-turn git-tree checkpoints, unified diff inspector & one-key revert for agent edits |
| 28 | **Inspect & Collab** | **Multi-Pane Broadcast Input** | `Cmd+Alt+I` / `Ctrl+Alt+I` | `tools/sync_input.rs` — Synchronized keystroke & IME composition broadcasting across active tab splits |
| 29 | **Inspect & Collab** | **Inline Charts, Codec & Hex** | Automatic / Toolbox | `tools/chart.rs` + `codec.rs` + `hex.rs` — Auto bar/sparkline charts, strict Base64/URL/Hex codec & hex+ASCII dump |
| 30 | **AI & Ecosystem** | **Teaching Mode** | `Cmd+Shift+L` / `Ctrl+Shift+L` | `tools/teaching.rs` — Background LLM breakdown explaining shell commands & flags step-by-step |
| 31 | **AI & Ecosystem** | **Error, Toolchain & Background Notifier** | Automatic | `tools/error_detect.rs` + `env_detect.rs` + `notify.rs` — 10-class zero-regex error detector, project env probe & OS alerts |
| 32 | **AI & Ecosystem** | **Hardened MCP Server & Activity** | `rift mcp` / `MCP Activity` | `mcp/` — UID-authenticated `0600` Unix-socket MCP host & live request audit log |

---

## Quickstart & Installation

### 1. Prebuilt Releases & Homebrew (macOS / Linux)

Download a prebuilt macOS `.dmg` or Linux tarball from [**GitHub Releases**](https://github.com/overkazaf/rift/releases), or install via the bundled Homebrew cask template (`packaging/homebrew/rift.rb`):

```bash
# Self-upgrade an installed Rift binary (SHA-256 verified against GitHub Releases)
rift upgrade
rift upgrade --check
rift upgrade --list
```

### 2. Build from Source (Stable Rust)

```bash
git clone https://github.com/overkazaf/rift.git
cd rift

# Recommended: GPU wgpu renderer (default)
cargo build --release
./target/release/rift

# Full Workbench: GPU wgpu + docked WebView browser + WASM plugin host
# (Linux WebView requires libwebkit2gtk-4.1-dev)
cargo build --release --features gpu,webview,plugins

# Lightweight CPU-only build (damage-tracked softbuffer, zero GPU dependencies)
cargo build --release --no-default-features

# Package macOS native application bundle (target/Rift.app -> /Applications/Rift.app)
./scripts/bundle_macos.sh --install
```

### 3. CLI Subcommands & Flags (`src/main.rs`)

```bash
rift                         # Launch the GPU-first terminal workbench
rift --config PATH           # Load and persist a custom config.toml
rift --list-keybindings      # Print effective keybinding table (including user overrides)
rift --demo list             # List 8 built-in interactive tutorials (blocks, splits, ai, palette, preview, agents, tabs, time-warp)
rift --demo agents           # Launch straight into an interactive sandboxed tutorial (or pass FILE.cast)
rift mcp                     # Run stdio <-> ~/.config/rift/mcp.sock Model Context Protocol bridge
rift agent-event <state>     # Report agent lifecycle hook: working | waiting | done | idle | error [--agent <slug>] [--pane ID]
rift upgrade [VERSION]       # Self-upgrade or pin a release version with SHA-256 verification
rift --version               # Print version (v0.5.0)
```

---

## Configuration Reference (`~/.config/rift/config.toml`)

Cloud AI stays completely disabled until you configure `[llm]` or accept the one-time consent dialog (`[ai] consent = "cloud" | "local" | "declined"`). All saves use symlink-preserving `0600` temp-file `fsync` + atomic `rename`.

```toml
[general]
theme           = "rift-neon"   # rift-neon | catppuccin-mocha | hacker-green | dracula | nord | solarized-dark | tokyo-night | cyberpunk | gruvbox | monokai
renderer        = "auto"        # "auto" | "gpu" | "cpu" (env override: RIFT_RENDERER=cpu|gpu|auto)
font_ligatures  = true          # HarfBuzz/rustybuzz shaping (on by default on GPU)
restore_session = true          # Restore windows, tabs, split ratios, CWDs, and agent queues
copy_on_select  = false
scroll_on_input = true
check_updates   = false         # Opt-in quiet daily release check

[llm]
provider = "openai"             # "openai" (OpenAI / DeepSeek / compatible) | "glm" | "ollama"
model    = "deepseek-chat"
api_url  = "https://api.deepseek.com"
# Omit api_key to read $DEEPSEEK_API_KEY / $OPENAI_API_KEY / $ZHIPUAI_API_KEY from env

# 100% offline local inference with Ollama:
# provider = "ollama"
# model    = "qwen2.5-coder:7b"
# api_url  = "http://127.0.0.1:11434"

[ai]
auto_fix = true                 # Show inline Tab-to-accept fix bar on non-zero exit codes
nl_hash  = true                 # Translate "# <intent>" at the shell prompt into a reviewable command

[agents]
enabled       = true
notify        = true            # Background desktop alert + dock badge when an agent needs approval
default_agent = "claude"        # claude | codex | gemini | agy | pi | opencode | aider | cursor | goose | amp | droid | kiro | copilot | qwen
dock_cols     = 40

[mcp]
enabled   = true
allow_run = "ask"               # "ask" (Deny-focused pane confirmation) | "never"

[security]
osc52 = "write-only"            # "write-only" (<=100 KB + toast, blocks clipboard reads) | "allow" | "deny"
```

---

## Keyboard Shortcuts

Commercial-standard defaults across macOS and Linux (`src/app/keymap.rs`). Rebind any chord under `[keybindings]` in `config.toml` or inspect with `rift --list-keybindings`.

| Category | Action | macOS | Linux |
|---|---|---|---|
| **Essentials** | Command Palette / Preferences | `Cmd+Shift+P` (`Cmd+P`) / `Cmd+,` | `Ctrl+Shift+P` (`Super+P`) / `Ctrl+Shift+,` |
| **Essentials** | Regex Find (`Aa` / `.*`) / Smart History | `Cmd+F` / `Cmd+Y` | `Ctrl+Shift+F` (`Super+F`) / `Ctrl+Alt+R` |
| **Essentials** | Copy / Paste / Font Zoom (`+`/`-`/`0`) | `Cmd+C` / `Cmd+V` / `Cmd+=/-/0` | `Ctrl+Shift+C` / `Ctrl+Shift+V` / `Ctrl+=/-/0` |
| **Agents & AI** | Agent Mission Control / Next Waiting Agent | `Cmd+Shift+;` / `Cmd+Shift+.` | `Ctrl+Shift+;` / `Ctrl+Shift+.` |
| **Agents & AI** | Docked AI Chat / Ask About This / Change Review | `Cmd+Shift+A` / `Cmd+K` / `Cmd+Shift+J` | `Ctrl+Shift+A` / — / `Ctrl+Shift+J` |
| **Tabs & Splits** | New Tab / Close Tab / Jump Tab 1–9 | `Cmd+T` / `Cmd+Shift+W` / `Cmd+1…9` | `Ctrl+Shift+T` / `Ctrl+Shift+W` / `Alt+1…9` |
| **Tabs & Splits** | Split Right / Split Down / Zoom / Equalize | `Cmd+D` / `Cmd+Shift+D` / `Cmd+Shift+Enter` / `Cmd+Ctrl+=` | `Super+D` / `Ctrl+Shift+D` / `Cmd+Shift+Enter` / `Cmd+Ctrl+=` |
| **Blocks & Tools** | Prev / Next Command Block | `Cmd+Shift+↑` / `Cmd+Shift+↓` | `Ctrl+Shift+↑` / `Ctrl+Shift+↓` |
| **Blocks & Tools** | Browser / SSH / HUD / TimeWarp | `Cmd+Shift+B` / `S` / `H` / `Z` | `Ctrl+Shift+B` / `S` / `H` / `Z` |
| **Blocks & Tools** | Git / Docker / CI/CD / File Manager | `Cmd+Shift+G` / `O` / `I` / `E` | `Ctrl+Shift+G` / `O` / `I` / `E` |
| **Blocks & Tools** | Record / Secret Mask / Audit / Broadcast | `Cmd+Shift+R` / `M` / `U` / `Cmd+Alt+I` | `Ctrl+Shift+R` / `M` / `U` / `Ctrl+Alt+I` |
| **Shaders** | CRT / Glitch / Neon / Matrix / Amber / Holo / Off | `Ctrl+Shift+1…6` · `Ctrl+Shift+0` | `Ctrl+Shift+1…6` · `Ctrl+Shift+0` |

---

## Related Ecosystem

Explore sibling developer workbenches and reverse-engineering systems by [@overkazaf](https://github.com/overkazaf):

| Project | Description |
|---|---|
| [**`cap`**](https://github.com/overkazaf/cap) | **Capture · Analyze · Publish** — Go + Wails/Svelte HTTP(S) MITM proxy & autonomous 4-specialist reverse-engineering workbench with LLM-ready JSONL export, automatic signature inference, 5-language codegen, and Service Gateway Pro. |
| [**`re-agent` (`0xAF-Re`)**](https://github.com/overkazaf/re-agent) | **Verifiable Reverse-Engineering & CTF Agent** — Multi-role `planner`/`executor`/`researcher`/`auditor` routing, 5 Defenses, 34 pure-Go binary/RE tools, 30 embedded skills, and a 3D WebGL Forensic Theater. |
| [**`VulnHunter4Ghidra`**](https://github.com/overkazaf/VulnHunter4Ghidra) | Hybrid Ghidra Decompiler High P-Code SSA & `angr` VEX/Z3 vulnerability detection and taint analysis workbench + headless SARIF scanner. |
| [**`D810G`**](https://github.com/overkazaf/D810G) | Ghidra MBA & OLLVM deobfuscation engine powered by 96 Mixed Boolean-Arithmetic simplification rules and Z3 equivalence proofs. |

---

## Contributing & Support

Issues and pull requests are welcome! Run `cargo build` (or `cargo build --features gpu,webview,plugins`) and `cargo test` before submitting changes, and attach screenshots for UI updates.

If Rift accelerates your daily terminal or coding-agent workflow, [**★ Star the repository**](https://github.com/overkazaf/rift) or [**support development on Ko-fi**](https://ko-fi.com/john5555555555).

## License

Released under the [MIT License](./LICENSE) © [0xaf (@overkazaf)](https://github.com/overkazaf).
