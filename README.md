<div align="center">

<img src="assets/icon.png" alt="Rift logo" width="112" height="112">

# Rift

**The GPU-first, AI-native terminal workbench built for modern engineering and coding agents.**

Native Rust performance with a zero-idle-wakeup engine. First-class Mission Control for 14 coding agents. Command blocks, 32 async developer tools, and local-first privacy — no account, no telemetry, bring your own key or Ollama.

[![License: MIT](https://img.shields.io/badge/license-MIT-ff2ebe.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-stable-00e5ff.svg?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Renderer](https://img.shields.io/badge/renderer-wgpu%20GPU--first-7a86ff.svg)](#performance--architecture)
[![Agents](https://img.shields.io/badge/coding%20agents-14%20built--in%20%2B%20custom-10a37f.svg)](#mission-control-for-ai-coding-agents)
[![Platform](https://img.shields.io/badge/platform-macOS%20%7C%20Linux-5865f2.svg)](#quickstart)
[![Ko-fi](https://img.shields.io/badge/support-Ko--fi-ff5e5b.svg?logo=ko-fi&logoColor=white)](https://ko-fi.com/john5555555555)

[**Website**](https://overkazaf.github.io/rift/) · [Performance](#performance--architecture) · [14 Coding Agents](#mission-control-for-ai-coding-agents) · [Features](#features) · [Quickstart](#quickstart) · [AI Setup](#ai-setup--configuration) · [Shortcuts](#keyboard-shortcuts)

<img src="docs/screenshots/hero.png" alt="Rift terminal workbench with GPU rendering, command blocks, inline AI fix suggestion, and docked AI chat sidebar" width="900">

</div>

---

## Why Rift

- **GPU-first, sub-millisecond rendering.** `wgpu` is enabled by default with a zero-upload terminal-only fast path, shared cross-window GPU device, scroll-shift row reuse, and graceful CPU `softbuffer` fallback. **0.2 ms** keystroke latency at `120×40`.
- **Zero-idle-wakeup engine.** Event-driven self-pipe PTY reader (**0 idle wakeups/sec**), adaptive agent polling (`100ms → 1000ms`), lazy inactive-tab reflow, SWAR `u64` ASCII fastpath, and 16 MiB structural-sharing TimeWarp.
- **Mission Control for 14 coding agents (+ custom).** Supervise `Claude Code`, `Codex`, `Gemini CLI`, **`Antigravity (agy)`**, **`pi`**, `opencode`, `Aider`, `Cursor CLI`, `Goose`, `Amp`, `Droid`, `Kiro CLI`, `Copilot CLI`, `Qwen Code`, and any `[agents.custom.<slug>]` CLI from one dock — with inline approvals, workflows, git worktree isolation, and policy-driven Autopilot.
- **Commercial-grade UX & multilingual input.** Unified modal stack, native macOS `NSPasteboard` clipboard, full DEC mouse reporting (`1000/1002/1003`, SGR/X10), full CJK/IME preedit with clause underlines, multi-monitor DPI scaling, drag-and-drop shell-escaped paths, regex Find bar, and live-synced Preferences.
- **32 non-blocking dev tools, local-first security.** Every panel (Git, Docker, CI/CD, Ports, Process Tree, HUD, SSH Tunnels, Network, System Info) runs via a PGID-timeout async runner with active-pane CWD/PID plumbing. No account, no telemetry, secret redaction before any AI/MCP read, and Preview-Then-Accept guardrails.

---

## Performance & Architecture

### GPU-First Rendering Pipeline

Rift compiles with `default = ["gpu"]` and renders directly through `wgpu` (Metal on macOS, Vulkan/DX12 on Linux), falling back automatically to the damage-tracked `softbuffer` CPU path if no GPU is available or when built with `--no-default-features` / configured with `renderer = "cpu"`.

| Viewport | Keystroke Frame | Scroll Frame | Full Repaint |
|---|---:|---:|---:|
| **`120×40`** | **0.2 ms** | **0.5 ms** | **2.1 ms** |
| **`200×60`** | **1.1 ms** | **1.6 ms** | **5.4 ms** |

- **Zero-upload terminal-only fast path:** When no chrome/overlay pixels changed, Rift submits instanced terminal glyph & rect quads directly on the GPU without touching or uploading a CPU framebuffer.
- **Process-wide `SharedGpuDevice`:** All windows share one `wgpu` device, queue, and shader pipelines, skipping `softbuffer` allocations completely on the GPU path.
- **Scroll-shift row-slot reuse:** Vertical scrolls shift existing row slots instead of re-shaping unchanged lines.
- **Bounded FxHash / LRU glyph & GID caches:** Hoisted per-row scratch buffers and background fallback-font prewarming eliminate allocation spikes and first-glyph hitches.
- **Zero-spawn UI sync:** Overlays, toasts, and tab bar sync cleanly on the frame loop with exact expiry wakeups.

### Zero-Idle-Wakeup Terminal Core

- **Self-pipe PTY reader (`src/pty.rs`):** Event-driven `poll` + wake-pipe design produces **0 idle wakeups/sec** when panes are quiet, uses a pooled read buffer to avoid per-chunk allocations, and raises `RLIMIT_NOFILE` at startup so dozens of panes never exhaust file descriptors.
- **Adaptive agent polling:** Process-tree inspection backs off from `100ms → 1000ms` when panes are idle and caches `(pane_uid, fg_pgid)` lookups.
- **Lazy inactive-tab resize & reflow:** Resizing a window reflows only visible panes immediately; hidden tabs defer reflow until focused.
- **SWAR `u64` ASCII fastpath & inline SGR:** Contiguous printable ASCII runs and ground-state SGR escape sequences bypass per-character VT dispatch and write straight into grid rows.
- **16 MiB structural-sharing TimeWarp (`src/tools/timewarp.rs`):** Captures screen history by FNV-1a hashing and interning `Arc<[Cell]>` rows with lazy frame materialization and a hard 16 MiB memory cap.
- **Clock-LRU cell extras & bounded inline images:** Lock-free/Clock-LRU cell extra storage removes the old 65k cap on hyperlinks/grapheme clusters, paired with a memory-bounded Kitty inline image store.

---

## Mission Control for AI Coding Agents

Run any supported coding agent in any pane. Rift detects it automatically (from the command, foreground process tree, interpreter script path, or window title), tracks its lifecycle across all windows and tabs, parses approval prompts and usage metrics right off the screen, and lets you act without switching panes.

<img src="docs/screenshots/mission-control.png" alt="Agent Mission Control dock showing Claude Code waiting on a RISKY approval, Antigravity (agy) working on gemini-2.5-pro, and pi finished with live ↑1.8k ↓420 $0.064 18.5%/200k metrics" width="900">

### 14 First-Class Built-In Agents

Every built-in agent is declared in a single canonical spec table (`src/agents/spec.rs`) governing detection, prompt delivery, exit sequences, approval patterns, and UI badges:

| # | Agent | Slug | Binary | Prompt Delivery | Clean Exit | Highlights |
|---:|---|---|---|---|---|---|
| 1 | **Claude Code** | `claude` | `claude` | Positional | `DoubleCtrlC` | Hooks (`UserPromptSubmit` / `Notification` / `Stop`), OSC 9, spinner & cost metrics |
| 2 | **Codex** | `codex` | `codex` | Positional | `DoubleCtrlC` | `notify` JSON hook, `Token usage` footer parser, approval menu parser |
| 3 | **Gemini CLI** | `gemini` | `gemini` | Flag (`-i`) | `DoubleCtrlC` | `✦ Gemini` title detection, interactive `-i` workflow delivery, approval prompts |
| 4 | **Antigravity (`agy`)** | `agy` | `agy` | Flag (`-i`) | **`DoubleCtrlD`** | Interactive `-i` prompt delivery, `DoubleCtrlD` clean restart, camelCase `hookEventName` lifecycle hooks (`PreInvocation`, `PreToolUse`, `PostToolUse`, `Stop`, `SessionStart`) & `antigravity` transcript auto-detection |
| 5 | **`pi`** | `pi` | `pi` | Positional (`[messages...]`) | `DoubleCtrlC` | `π - ` / `pi - ` title detection, braille `Working...` spinner tracking, dedicated footer metrics parser (`↑in ↓out $cost pct%/ctx`) |
| 6 | **opencode** | `opencode` | `opencode` | Positional | `DoubleCtrlC` | `oc \| ` title detection, `Allow once / Allow always` permission parser |
| 7 | **Aider** | `aider` | `aider` | Typed (TUI) | `DoubleCtrlC` | Python `-m aider` & package detection, `Tokens: sent/received` cost parser, `(Y)es/(N)o` prompts |
| 8 | **Cursor CLI** | `cursor` | `cursor-agent` | Positional | `DoubleCtrlC` | `Run (once)` & allowlist prompt parsing, `~/.cursor/bin` discovery |
| 9 | **Goose** | `goose` | `goose` | Auto (`--help`) | `DoubleCtrlC` | `goose session` title detection, tool approval prompts, `~/.local/share/goose/bin` |
| 10 | **Amp** | `amp` | `amp` | Auto (`--help`) | `DoubleCtrlC` | `@sourcegraph/amp` package & `amp - ` title detection, tool-call approvals |
| 11 | **Droid** | `droid` | `droid` | Auto (`--help`) | `DoubleCtrlC` | `@factory/cli` & `Factory Droid` detection, `~/.factory/bin` discovery |
| 12 | **Kiro CLI** | `kiro` | `kiro-cli` | Auto (`--help`) | `DoubleCtrlC` | `kiro-cli` / `kiro` detection, tool trust & action approval prompts |
| 13 | **Copilot CLI** | `copilot` | `copilot` | Auto (`--help`) | `DoubleCtrlC` | `@github/copilot` package & title detection, tool execution confirmation |
| 14 | **Qwen Code** | `qwen` | `qwen` | Flag (`-i`) | `DoubleCtrlC` | `@qwen-code/qwen-code` package detection, interactive `-i` workflow delivery |

> **Spotlight — Antigravity (`agy`) & `pi`:**
> - **`agy`** uses `-i` for interactive workflow prompts, exits cleanly via `DoubleCtrlD` on restart, and supports camelCase `hookEventName` JSON payloads (`PreInvocation`, `PreToolUse`, `PostToolUse`, `Notification`, `Stop`, `SessionStart`) in `rift agent-event` with automatic `AgentKind::Agy` attribution from `transcriptPath`.
> - **`pi`** accepts positional `[messages...]` prompts, is detected via `π - ` / `pi - ` titles and `@earendil-works/pi-coding-agent` / `@mariozechner/pi-coding-agent` packages, tracks braille `Working...` spinners, and parses `↑1.2k ↓340 ... $0.042 14.5%/200k` footers directly onto the Mission Control card.

### Custom Agent Registry (`[agents.custom.<slug>]`)

Bring any internal or third-party CLI agent into Mission Control, New Agent, Workflows, Autopilot, and `rift agent-event` via `~/.config/rift/config.toml` (`src/agents/custom.rs`). Custom agents compile down to the exact same `AgentSpec` as built-ins and support quote-aware multi-line TOML array parsing:

```toml
[agents.custom.mycoder]
name = "MyCoder"
binary = "mcode"
args = ["--interactive", "--model", "fast"]
binaries = ["mycoder-cli"]
packages = ["@acme/mycoder-cli"]
title_patterns = ["mycoder"]
non_interactive = ["mcp", "--list-models"]
approval_patterns = [
  "allow mycoder?",
  "approve tool, continue?",
]
delivery = "flag:-i"         # auto | positional | typed | flag:-i (or any flag)
exit = "ctrl-d"              # ctrl-c | ctrl-d | slash-exit
glyph = "Z"
color = "#4285F4"
enabled = true
```

### Act Directly From the Mission Control Dock (`Cmd+Shift+;`)

- **Inline Approve / Deny:** Waiting cards expand with the requested command or file edit and the agent's own numbered options (`[1 Approve] [2 Always] [3 Deny]`). Shell commands are screened through Preview-Then-Accept first (risky commands get a red **RISKY** badge; critical commands require a second confirmation press), and Rift re-reads the screen immediately before sending keystrokes.
- **Reply, Broadcast & Interrupt:** Press `r` for an inline IME/clipboard-aware reply composer; `Space` to mark cards and `b` to broadcast one prompt to multiple agents (skipping any paused on an approval menu); `Esc` to interrupt; `R` to cleanly restart with the agent's `exit` sequence; `v` to open per-turn Change Review diffs.
- **Jump & Alerts:** `Cmd+Shift+.` cycles through agents waiting for you. Tabs show agent counts and an amber attention dot; macOS notifications and dock badges alert you when Rift is in the background.
- **New Agent & Grid Layouts:** Run `agent` in the Command Palette (`Cmd+Shift+P` / `Cmd+P`) to launch any installed agent in the current directory or in an isolated git worktree (`../<repo>-<agent>-<n>`), or spin up `2×1`, `2×2`, and `3×2` multi-agent worktree grids.
- **Dock Keys:** `↑`/`↓` or `j`/`k` select · `Enter` jump · `1`–`3` answer (or `1`–`9` jump) · `Esc` interrupt · `r` reply · `b` broadcast · `Space`/`a`/`c` mark · `v` review · `t` task queue · `p`/`P` autopilot · `w` always allow · `f` forward review feedback · `S` stop workflow · `R` restart · `x` close · `m` context menu · `Tab` compact/expanded · `n` next waiting.

### Workflows & Task Queues

All workflows live in the Command Palette (`workflow`) and can be extended in `~/.config/rift/workflows.toml`:

| | |
|---|---|
| **Best of N & Side-by-Side Compare:** Race 2–4 agents (mix Claude, Codex, Gemini, `agy`, `pi`, or custom agents) in isolated git worktrees, run your test suite in the background, and compare files, diffs, test pass/fail, duration, and cost side by side (`m` merge, `d`/`D` discard worktrees, `a` ask AI to judge). | <img src="docs/screenshots/workflow-compare.png" alt="Best-of-4 workflow comparison across Claude Code, Codex, Antigravity (agy), and pi showing file counts, test results, duration, cost, and diff pane" width="440"> |
| **Per-Agent Task Queue (`t`):** Queue multi-line follow-up prompts per agent. When a turn finishes and the agent sits idle, a cancellable 3-second countdown dispatches the next task. Queues persist across restarts in `session.json`. | <img src="docs/screenshots/workflow-queue.png" alt="Per-agent Task Queue overlay for Antigravity (agy) showing queued follow-up prompts over the Mission Control dock" width="440"> |

Also included: **Write & Review** (writer + reviewer loop with `VERDICT: APPROVED / CHANGES REQUESTED` and `f` to forward feedback, or `auto_forward = true`) and **Fix Failing Tests** (runs your test command, feeds the last 120 failure lines to the agent, and re-tests automatically until green).

<details>
<summary>Example <code>~/.config/rift/workflows.toml</code></summary>

```toml
[[workflow]]
name = "Refactor with review"
description = "Claude writes, Codex reviews"
strategy = "write-review"        # single | best-of | write-review | fix-tests
agents = ["claude", "codex"]     # writer first, reviewer second
worktree = true                  # new git worktree vs current directory
rounds = 2
auto_forward = false             # true: forward reviewer feedback automatically
test = "cargo test"
prompt = """
You are on branch {branch} in {cwd}.
Task: {task}
Keep the change small and add tests.
"""

[[workflow]]
name = "Bake-off"
agents = ["claude", "codex", "agy", "pi"]   # multiple agents imply best-of
prompt = "{task}"
```

</details>

### Autopilot & Policy Engine

Stop babysitting routine approvals. **Autopilot** (`p` per agent, `P` globally — **off by default**) auto-answers routine prompts matching your policy after a cancellable countdown (`Esc` cancels), logging every decision to `~/.config/rift/policy.log`.

<img src="docs/screenshots/autopilot.png" alt="Autopilot countdown on Claude Code alongside Antigravity (agy) and pi cards with the Policy Log spanning claude, agy, pi, codex, opencode, and qwen" width="840">

> **Hard Safety Boundary:** Critical commands (`rm -rf` on system paths, `curl | sh`, `dd`, fork bombs) are **never** auto-approved regardless of policy rules — pane prompts are answered **No** and MCP `run_command` falls back to the critical confirm dialog (Deny default). Protected paths (`.git/**`, `.env*`, `*.pem`, `~/.ssh/**`, CI configs, `.rift/**`) and paths outside the repo root (symlink-resolved) cannot be auto-approved. Repo-local `.rift/policy.toml` files require explicit SHA-256 trust confirmation (`~/.config/rift/policy-trust`).

<details>
<summary>Example <code>~/.config/rift/policy.toml</code></summary>

```toml
[autopilot]
countdown_ms = 1500        # 0 = immediate; user policy only

[policy]
defaults = true            # built-in safe read/test/in-repo-edit defaults

[[rule]]
id = "make-test"
tool = "bash"              # bash | edit | write | file | read | web_fetch | mcp
program = "make"
subcommand = ["test", "lint"]
without_flags = ["--prod"]
action = "approve"         # approve | deny | ask
reason = "safe in this repo"

[[rule]]
id = "codex-docs"
tool = ["edit", "write"]
agent = "codex"
paths = ["{repo}/docs/**"]
action = "approve"

[[rule]]
id = "no-secret-greps"
tool = "bash"
program = ["rg", "grep"]
command = "* password*"
action = "deny"
reason = "do not search for passwords"
```

</details>

### Agent Lifecycle Hooks (`rift agent-event`)

Screen heuristics work out of the box, and hooks make state transitions instantaneous over Rift's Unix socket using `$RIFT_PANE_ID`:

- **Claude Code (`~/.claude/settings.json`):**
  ```json
  {
    "hooks": {
      "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "rift agent-event working" }] }],
      "Notification":     [{ "hooks": [{ "type": "command", "command": "rift agent-event waiting" }] }],
      "Stop":             [{ "hooks": [{ "type": "command", "command": "rift agent-event done" }] }]
    }
  }
  ```
- **Antigravity (`agy`):** Pipe camelCase hook payloads (`hookEventName`: `PreInvocation`, `PreToolUse`, `PostToolUse`, `Notification`, `Stop`, `SessionStart`) directly into `rift agent-event` — Rift auto-detects `agy` from `transcriptPath` and maps `lastUserInput` / `cwd` automatically.
- **Codex CLI (`~/.codex/config.toml`):** `notify = ["rift", "agent-event", "done", "--agent", "codex"]`
- **Any built-in or custom agent:** `rift agent-event working|waiting|done|idle|error [--agent <slug>] [--pane ID] [--message TEXT] [--cwd DIR] [--verbose]` (exits `0` silently if Rift isn't running so hooks never fail an agent).

---

## Features

### Commercial-Grade UX, Search & Preferences

| | |
|---|---|
| **Upgraded Regex & Case-Sensitive Find (`Cmd+F`):** Anchored cleanly below the tab bar with clickable `Aa` (case) and `.*` (regex) toggles, live invalid-regex diagnostics, O(log M) binary-search visible match slicing, query preservation on reopen, selection seeding, and full IME input support. | <img src="docs/screenshots/search-regex.png" alt="Upgraded scrollback Find bar anchored below the tab bar with Aa case-sensitive and .* regex toggles matching WARN, ERROR, and 429 across scrollback" width="440"> |
| **Live-Synced Preferences (`Cmd+,`) & Topmost Toasts:** Edit theme, font size, grid defaults, scrollback, `copy_on_select`, `scroll_on_input`, `option_as_meta`, `shift_enter`, and inspect live keybindings and version info across **Look, Term, FX, AI, Keys, and About**. Severity-coded **Toasts** (`Info`, `Success`, `Warning`, `Danger`) render on a dedicated topmost layer above overlays and below blocking modals. | <img src="docs/screenshots/preferences.png" alt="Live-synced Preferences panel (Look, Term, FX, AI, Keys, About) alongside a topmost Toast notification showing Saved config.toml and rift v0.5.0 (wgpu GPU)" width="440"> |

- **Unified Modal Stack:** Single focus/input-capture layer across overlays, menus, and blocking dialogs — zero ghost modals and zero mouse click-through leaks.
- **Full CJK / IME & Multilingual Input:** Native inline preedit with clause underlines and caret anchoring across the terminal, Find bar, and Mission Control composers, plus automatic Nerd Font / Powerline / CJK font fallback.
- **Native Clipboard & Full Mouse Protocol:** Direct macOS `NSPasteboard` integration (Wayland `wl-copy`/`wl-paste` and `xsel`/`xclip` on Linux), full DEC mouse reporting (`1000` / `1002` / `1003`, SGR 1006 / X10 encodings, modifier encoding, wheel-under-cursor), and Kitty keyboard protocol support.
- **Multi-Monitor DPI & Drag-and-Drop:** Instant `ScaleFactorChanged` glyph & layout rescaling across Retina/external displays; dropping files or folders onto a pane inserts properly shell-escaped paths.
- **Scrollable Overflow Tab Bar & Safe Quit:** Tabs enforce a readable minimum width with left/right scroll chevrons when overflowing, inline double-click rename, drag reorder, right-click tab context menu, automatic session restore, and `Cmd+Q` running-process confirmation so work is never lost accidentally.

### Command Blocks & Safe Rerun (`ExecPreview`)

Auto-injected OSC 133 / OSC 7 hooks for **zsh, bash, and fish** (without ever modifying your rc files) group every command and its output into interactive blocks with exit-code gutters, duration chips, folding, navigation (`Cmd+Shift+↑/↓`), and a hover toolbar (copy command, copy output, ask AI, fold, and **safe rerun** routed through Preview-Then-Accept).

| | |
|---|---|
| <img src="docs/screenshots/blocks.png" alt="Command blocks with green and red exit-code gutters, duration chips, and hover toolbar" width="440"> | <img src="docs/screenshots/preview-accept.png" alt="Preview-Then-Accept modal flagging a critical command and requiring typed yes confirmation" width="440"> |

### Splits, Tabs & Sessions

Recursive horizontal/vertical splits with geometric focus, zoom, equalize, swap, drag-resize, and multi-window support. Windows, tabs, split ratios, working directories, and agent task queues restore automatically on relaunch (`restore_session = true`).

<img src="docs/screenshots/splits.png" alt="Four split panes across tabs with scrollable overflow tab bar" width="840">

### Built-In AI Workbench

| | |
|---|---|
| **Docked AI Chat (`Cmd+Shift+A`):** Streaming sidebar docked beside your panes. Works with OpenAI-compatible APIs (DeepSeek, OpenAI, GLM…) or 100% offline with Ollama. | <img src="docs/screenshots/ai-chat.png" alt="AI chat sidebar docked on the right streaming a response" width="420"> |
| **Ask About This (`Cmd+K`):** Context-aware popover anchored to your selection, hovered block, last block, or screen. | <img src="docs/screenshots/cmdk.png" alt="Cmd+K inline AI popover anchored to a command block" width="420"> |
| **Inline Fixes:** When a command fails, Rift surfaces a corrected command inline at the prompt (`Tab` accept, `Esc` dismiss). | <img src="docs/screenshots/fix-suggestion.png" alt="Failed cargo build showing an inline AI fix suggestion bar" width="420"> |
| **`# natural language`:** Type `# find the 10 largest files` (or `# 找出占空间最大的10个文件`) and press Enter — Rift types the generated command into your prompt for review and never auto-executes it. | <img src="docs/screenshots/nl-command.png" alt="Natural language # prompt translated into a shell command" width="420"> |

Also included: **Advisor** (second-opinion command risk review), **Teaching Mode** (`Cmd+Shift+L`, line-by-line command breakdown before execution), and opt-in local **Observer** workflow insights (`Cmd+Shift+N`).

### Command Palette, Built-In Browser, Effects & Tutorials

| | |
|---|---|
| **Command Palette (`Cmd+Shift+P` / `Cmd+P`):** Frecency-ranked fuzzy search plus parameterized commands (`theme`, `font`, `open`, `ssh`, `cd`, `agent`, `workflow`, `>`, `?`). | <img src="docs/screenshots/palette.png" alt="Command palette with fuzzy search results" width="420"> |
| **Built-In Browser (`Cmd+Shift+B`):** Resizable docked WebView panel (`--features webview`) with smart URL/search bar and `Cmd`+click link opening inside Rift. | <img src="docs/screenshots/browser.png" alt="Built-in browser panel docked beside the terminal" width="420"> |
| **6 Built-In Screen Effects (`Ctrl+Shift+1…6`):** CRT, Glitch, Neon Glow, Matrix Rain, Amber, and Hologram, paired with **`rift-neon`** + 9 bundled themes (`catppuccin-mocha`, `hacker-green`, `dracula`, `nord`, `solarized-dark`, `tokyo-night`, `cyberpunk`, `gruvbox`, `monokai`). | <img src="docs/screenshots/effects-crt.png" alt="CRT screen effect with scanlines and curvature" width="420"> |
| **Live System HUD (`Cmd+Shift+H`) & Interactive Tutorials (`rift --demo list`):** Non-blocking CPU/memory/disk/git/uptime HUD strip and interactive keymap-aware asciinema tutorials (`Help → Tutorials…`). | <img src="docs/screenshots/hud.png" alt="System HUD strip showing CPU, memory, disk, git status, and uptime" width="420"> |

<img src="docs/screenshots/tutorials.png" alt="Interactive tutorial player showing key overlays, captions, and playback controls" width="840">

---

## Core Reliability & Async Dev Tools

Rift ships with **32 built-in developer tools** engineered so slow shells, network mounts, or hung subprocesses can never freeze the UI:

- **Unified PGID-Timeout Background Runner (`src/tools/bg_cmd.rs`):** Every dev-tool command runs asynchronously in its own Unix process group (`process_group(0)`) with bounded concurrent stdout/stderr draining, single-flight generation deduplication, cooperative cancellation, and `SIGHUP → grace → SIGKILL` group teardown. Powers **Git Panel, CI/CD Panel, Docker Panel, Port Dashboard, SSH Tunnels, Process Tree, Network Monitor, System Info, HUD, and File Manager** — all wired to the active pane's live CWD and PID.
- **Hardened SSH (`russh`):** Native `SSH_AUTH_SOCK` agent authentication, built-in OpenSSH `~/.ssh/known_hosts` host-key verification (`|1|` HMAC-SHA1, wildcards, `!negation`, `@revoked`, fail-closed on unreadable stores, `0700`/`0600` atomic learning), volatile password zeroization, and non-blocking I/O backpressure.
- **WASM Plugin Sandboxing (`--features plugins`):** `wasmtime`-based plugin host hardened with fuel metering and strict memory bounds.
- **MCP Server Hardening (`rift mcp`):** Zero-window safety, umask-free `0600` Unix socket bind, bidirectional UID peer verification across server and client bridges, 20 req/s per-client rate limiting, secret redaction on all reads, and `Preview-Then-Accept` gating on `run_command`.
- **Atomic Symlink-Preserving Persistence:** `config.toml` and `session.json` write to sibling PID+sequence-unique `0600` temporary files with `fsync` followed by atomic `rename` (preserving dotfile symlinks, comments, and secrets while preventing partial writes or multi-instance `.tmp` races).
- **Rich Shell History (`Cmd+Y`):** Full `~/.zsh_history` un-metafy decoding alongside Fish and Bash history parsing.
- **Private Rotated Audit Log (`Cmd+Shift+U`):** Written with `0600` permissions to `~/.config/rift/audit.log`, secret-redacted by default, and auto-rotated at 10 MiB (`audit.log.1`).
- **URL Scheme Validation:** Strict `http`/`https` scheme allowlisting across smart URL launching and embedded WebView navigation guards.

---

## Built-In MCP Server (`rift mcp`)

Connect external coding agents to your live Rift panes via the [Model Context Protocol](https://modelcontextprotocol.io):

```bash
# Claude Code
claude mcp add rift -- rift mcp
```

```toml
# Codex (~/.codex/config.toml)
[mcp_servers.rift]
command = "rift"
args = ["mcp"]
```

| Tool / Resource | Description |
|---|---|
| `list_panes` | Tabs and panes: id, title, cwd, running command, detected coding agent, dimensions, focus |
| `read_pane` | Last N rows (optional scrollback), ANSI stripped and secrets redacted |
| `list_blocks` / `read_block` | Recent OSC 133 command blocks and block output (64 KB tail cap) |
| `search_scrollback` | Case-insensitive search over redacted scrollback with surrounding lines |
| `run_command` | Requests approval in pane (Default: **Deny**); critical commands never auto-approve |
| `rift://pane/{id}/screen`, `…/blocks` | Live pane screen and block MCP resources |

Configure in `~/.config/rift/config.toml` under `[mcp]` (`enabled = true`, `allow_run = "ask" | "never"`). Listens on `~/.config/rift/mcp.sock` (`0600`, override with `RIFT_MCP_SOCK`), verified by peer UID, and audited in **Command Palette → MCP Activity**.

---

## How It Compares

| | **Rift** | Ghostty | Warp | iTerm2 |
|---|---|---|---|---|
| Open source | ✅ MIT | ✅ MIT | ❌ | ✅ GPL |
| Native app | ✅ Rust | ✅ Zig | ✅ Rust | ✅ Obj-C |
| GPU rendering | ✅ Default (`wgpu`) + CPU fallback | ✅ | ✅ | ✅ Metal |
| Zero account / telemetry | ✅ | ✅ | ◐ AI needs login | ✅ |
| AI Coding Agent Mission Control | ✅ 14 built-in + custom | ❌ | ◐ Warp-only | ❌ |
| Multi-agent Git worktree workflows | ✅ Best-of-N, Write & Review, Queue | ❌ | ❌ | ❌ |
| Command blocks (OSC 133) | ✅ | ❌ | ✅ | ◐ marks |
| Built-in AI chat / `# NL` / auto-fix | ✅ BYOK + Ollama | ❌ | ✅ | ◐ plugin |
| Dangerous-command preview | ✅ Preview-Then-Accept | ❌ | ❌ | ❌ |
| Built-in async dev tools & browser | ✅ 32 tools + WebView | ❌ | ❌ | ◐ |
| Screen effects / shaders | ✅ 6 built-in | ✅ custom shaders | ❌ | ❌ |
| Platforms | macOS, Linux | macOS, Linux | macOS, Linux, Windows | macOS |

<sub>✅ yes · ◐ partial · ❌ no. Based on public docs as of 2026. Open an issue if anything is outdated.</sub>

---

## Quickstart

Download a prebuilt macOS `.dmg` or Linux tarball from [Releases](https://github.com/overkazaf/rift/releases), or build from source with stable Rust:

```bash
git clone https://github.com/overkazaf/rift.git
cd rift

# Default release build (GPU wgpu renderer enabled by default)
cargo build --release
./target/release/rift

# Full build with built-in WebView browser panel (needs WebKitGTK on Linux)
cargo build --release --features gpu,webview

# Lightweight CPU-only build (softbuffer fallback, zero GPU dependencies)
cargo build --release --no-default-features
```

### macOS App Bundle

Creates `target/Rift.app` with generated `.icns`, `Info.plist` synced to `Cargo.toml`, and build sanity checks (version + WebKit linkage):

```bash
./scripts/bundle_macos.sh            # build + package target/Rift.app
./scripts/bundle_macos.sh --install  # also replace /Applications/Rift.app
open target/Rift.app
```

### Feature Flags

| Feature | Default | What it enables |
|---|:---:|---|
| `gpu` | **On** | `wgpu` GPU-first renderer (glyph atlas, instanced quads, ligatures, GPU effects) |
| `webview` | Off | Built-in docked browser panel (`wry`; requires WebKitGTK on Linux) |
| `plugins` | Off | Experimental `wasmtime` WASM plugin host (fuel + memory bounds) |

### CLI & Self-Upgrade

```bash
rift --help                # usage & options
rift --version             # print version
rift --config PATH         # load/save a specific config.toml
rift --list-keybindings    # print active keybindings table (including custom overrides)
rift --demo list           # list built-in interactive tutorials (or pass FILE.cast)

rift upgrade               # upgrade to latest GitHub Release (SHA-256 verified)
rift upgrade --list        # list all releases
rift upgrade --check       # check only (exit 10 when an update is available)
rift upgrade 0.5.0         # install a specific version
```

Opt in to quiet once-a-day update checks via `[general] check_updates = true` (disabled by default).

---

## AI Setup & Configuration

Config lives at `~/.config/rift/config.toml` (or `--config PATH`). Cloud AI stays off until you configure `[llm]` or accept the one-time consent prompt (`[ai] consent = "cloud" | "local" | "declined"`). Secrets are redacted before any text is sent.

```toml
[general]
theme = "rift-neon"      # rift-neon + 9 built-in themes
renderer = "auto"        # "auto" | "gpu" | "cpu" (override with RIFT_RENDERER=...)
font_ligatures = true    # default: on on GPU, off on CPU
restore_session = true
copy_on_select = false
scroll_on_input = true

[llm]
provider = "openai"      # "openai" | "glm" | "ollama"
model    = "deepseek-chat"
api_url  = "https://api.deepseek.com"
# api_key = "..."        # optional; falls back to $DEEPSEEK_API_KEY / $OPENAI_API_KEY / $ZHIPUAI_API_KEY

# Or run 100% offline with Ollama:
# provider = "ollama"
# model    = "llama3.2"
# api_url  = "http://localhost:11434"

[ai]
auto_fix = true          # inline fix suggestion on failed commands
nl_hash  = true          # "# ..." at prompt -> generated command

[agents]
enabled = true
notify = true            # desktop notification + dock badge
sound = false
default_agent = "claude" # claude | codex | gemini | agy | pi | ... or custom slug
dock_cols = 40
approval_patterns = ["ship it?"]

[security]
osc52 = "write-only"     # "write-only" (default, <=100 KB + toast) | "allow" | "deny"
```

Run with `RIFT_PROFILE=1` to print per-phase frame timings every 120 frames, or `RIFT_RENDERER=cpu|gpu|auto` to override the renderer.

---

## Keyboard Shortcuts

Commercial-standard macOS and Linux defaults (defined in `src/app/keymap.rs`). Override or unbind any action under `[keybindings]` in `config.toml`, or run `rift --list-keybindings` to inspect your active map.

### Essentials

| Action | macOS | Linux |
|---|---|---|
| Command palette | `Cmd+Shift+P` or `Cmd+P` | `Ctrl+Shift+P` or `Super+P` |
| Preferences | `Cmd+,` or `Cmd+Shift+,` | `Ctrl+Shift+,` |
| Search scrollback (`Aa` / `.*`) | `Cmd+F` or `Cmd+Shift+F` | `Ctrl+Shift+F` or `Super+F` |
| Smart history search | `Cmd+Y` | `Ctrl+Alt+R` |
| Autocomplete | `Cmd+.` (or `Ctrl+Space` at prompt) | `Ctrl+Shift+Space` |
| Copy / Paste / Select all | `Cmd+C` / `Cmd+V` / `Cmd+A` | `Ctrl+Shift+C` / `Ctrl+Shift+V` / `Super+A` |
| Font zoom in / out / reset | `Cmd+=` / `Cmd+-` / `Cmd+0` | `Ctrl+=` / `Ctrl+-` / `Ctrl+0` |
| Clear terminal scrollback | `Cmd+Alt+K` | `Ctrl+Shift+Backspace` |
| Quit (confirms if busy) | `Cmd+Q` | `Ctrl+Shift+Q` |

### AI & Agent Mission Control

| Action | macOS | Linux |
|---|---|---|
| Agent Mission Control dock | `Cmd+Shift+;` | `Ctrl+Shift+;` |
| Jump to next waiting agent | `Cmd+Shift+.` | `Ctrl+Shift+.` |
| Review changes since checkpoint | `Cmd+Shift+J` | `Ctrl+Shift+J` |
| Docked AI chat sidebar | `Cmd+Shift+A` | `Ctrl+Shift+A` |
| Ask AI about selection / block | `Cmd+K` | — |
| Accept / dismiss inline fix | `Tab` / `Esc` | `Tab` / `Esc` |
| Natural language → command | `# …` + `Enter` | `# …` + `Enter` |

### Windows, Tabs, Panes & Blocks

| Action | macOS | Linux |
|---|---|---|
| New tab / Close tab | `Cmd+T` (`Cmd+Shift+T`) / `Cmd+Shift+W` | `Ctrl+Shift+T` / `Ctrl+Shift+W` |
| Jump to tab 1–8 / 9th (last) | `Cmd+1` … `Cmd+9` | `Alt+1` … `Alt+9` |
| Previous / Next tab | `Cmd+Shift+[` / `]` · `Ctrl+(Shift+)Tab` | `Ctrl+Shift+[` / `]` · `Ctrl+(Shift+)Tab` |
| New window / Close window | `Cmd+N` / `Cmd+Alt+W` | `Super+N` / `Ctrl+Alt+Shift+W` |
| Split right / Split down | `Cmd+D` / `Cmd+Shift+D` (`Cmd+Shift+-`) | `Super+D` / `Ctrl+Shift+D` |
| Close pane | `Cmd+W` | `Cmd+W` |
| Focus pane (geometric / cycle) | `Cmd+Alt+Arrows` · `Cmd+[` / `Cmd+]` | `Alt+Arrows` |
| Resize / Swap pane | `Cmd+Ctrl+Arrows` / `Cmd+Ctrl+Shift+Arrows` | `Cmd+Ctrl+Arrows` / `Cmd+Ctrl+Shift+Arrows` |
| Zoom / Equalize panes | `Cmd+Shift+Enter` / `Cmd+Ctrl+=` | `Cmd+Shift+Enter` / `Cmd+Ctrl+=` |
| Previous / Next command block | `Cmd+Shift+↑` / `Cmd+Shift+↓` | `Ctrl+Shift+↑` / `Ctrl+Shift+↓` |

### Dev Tools, Browser & Effects

| Action | macOS | Linux |
|---|---|---|
| Built-in browser panel | `Cmd+Shift+B` | `Ctrl+Shift+B` |
| SSH manager / HUD / Time Warp | `Cmd+Shift+S` / `H` / `Z` | `Ctrl+Shift+S` / `H` / `Z` |
| Git / Docker / CI/CD panels | `Cmd+Shift+G` / `O` / `I` | `Ctrl+Shift+G` / `O` / `I` |
| File manager / Regex / Heatmap | `Cmd+Shift+E` / `X` / `Y` | `Ctrl+Shift+E` / `X` / `Y` |
| Recording / Secret mask / Audit log | `Cmd+Shift+R` / `M` / `U` | `Ctrl+Shift+R` / `M` / `U` |
| Teaching mode / Observer / Compare | `Cmd+Shift+L` / `N` / `K` | `Ctrl+Shift+L` / `N` / `K` |
| Broadcast input to all panes | `Cmd+Alt+I` | `Ctrl+Alt+I` |
| Welcome guide / shortcut help | `Cmd+Shift+/` (`Cmd+Shift+?`) | `Ctrl+Shift+/` |
| Effects (CRT / Glitch / Neon / Matrix / Amber / Holo / Off) | `Ctrl+Shift+1…6` · `Ctrl+Shift+0` | `Ctrl+Shift+1…6` · `Ctrl+Shift+0` |
| Effect intensity `+` / `-` | `Ctrl+Shift+=` / `Ctrl+Shift+-` | `Ctrl+Shift+=` / `Ctrl+Shift+-` |

---

## Architecture

~139k lines of Rust across 234 source files, compiling into a single native binary. See [`ARCHITECTURE.md`](ARCHITECTURE.md) and [`docs/architecture/`](docs/architecture/) for full subsystem architecture deep dives and diagrams.

```
src/
├── main.rs              CLI dispatch (mcp, agent-event, upgrade, --demo, --list-keybindings), RLIMIT_NOFILE
├── pty.rs               Zero-idle-wakeup self-pipe PTY reader, pooled buffers, process groups
├── app/                 Event loop, unified modal stack, keymap, mouse, IME, tabs, panes, overlays
├── terminal/            VT parser, SWAR ASCII & fast-SGR fastpaths, reflow, OSC 133/7/8/52, Kitty images/keys
├── renderer/            GPU-first wgpu pipeline (SharedGpuDevice, zero-upload path, scroll reuse), CPU fallback, shaping
├── window/              Multi-window manager, tabs, recursive split tree, selection
├── shell_integration/   Embedded zsh/bash/fish OSC 133/7 hooks (never touches rc files)
├── blocks_ui/           Command blocks: gutter, chips, hover toolbar, folding, safe rerun
├── agents/              14 built-in specs, [agents.custom.*] registry, Mission Control dock, metrics, Autopilot policy
├── review/              Per-turn git-tree checkpoints, diff overlay, revert
├── workflow/            Best-of-N + compare/merge, Write & Review, Fix Tests, task queues, workflows.toml
├── mcp/                 Hardened Unix-socket MCP server & `rift mcp` stdio bridge
├── ai/                  LLM backends (OpenAI-compatible, GLM, Ollama), streaming chat, Cmd+K, auto-fix, # NL
├── network/             russh SSH (SSH_AUTH_SOCK + known_hosts) & wry WebView browser panel
├── tools/               PGID-timeout bg_cmd runner + 32 async dev tools (Git, Docker, CI, HUD, TimeWarp, Search…)
├── ui/                  UI kit, topmost severity Toasts, scrollable TabBar, live Preferences, menus, confirm modals
├── effects/             6 screen shaders/effects (CRT, Glitch, Neon, Matrix, Amber, Hologram)
├── config/              Atomic merge-preserving config.toml, themes (rift-neon + 9)
├── plugin/              Fuel-metered WASM plugin host (feature `plugins`)
└── platform/            macOS native NSPasteboard, transparency & app integration
```

---

## Contributing

Issues and PRs are welcome!

1. Fork the repository and create a feature branch.
2. Run `cargo build` (add `--features gpu,webview` to exercise the browser path) and `cargo test`.
3. Keep changes focused and include screenshots for UI work.

Found a bug or an inaccurate detail? [Open an issue](https://github.com/overkazaf/rift/issues).

## Support

Rift is built in the open. If it speeds up your terminal or agent workflows, [**star the repo**](https://github.com/overkazaf/rift) or [**buy me a coffee on Ko-fi**](https://ko-fi.com/john5555555555).

## License

[MIT](LICENSE) © [overkazaf](https://github.com/overkazaf)
