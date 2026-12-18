#[cfg(target_os = "macos")]
extern crate objc;

#[allow(dead_code)]
mod agents;
mod app;
mod blocks_ui;
mod config;
mod input;
mod mcp;
mod pty;
mod shell_integration;
mod wake;
mod terminal;
mod renderer;
mod window;
mod ui;
mod review;
mod workflow;
mod network;
#[allow(dead_code)]
mod ai;
#[allow(dead_code)]
mod effects;
#[allow(dead_code)]
mod tools;
#[allow(dead_code)]
mod plugin;
mod platform;
mod screenshot;
mod update;
#[cfg(test)]
mod audit;

use winit::event_loop::EventLoop;

fn main() {
    // CLI argument parsing (no external crate)
    let args: Vec<String> = std::env::args().collect();
    // `rift mcp`: stdio <-> running Rift's MCP socket (for `claude mcp add rift -- rift mcp`).
    if args.get(1).map(String::as_str) == Some("mcp") {
        std::process::exit(mcp::bridge::run());
    }
    // `rift agent-event <state>`: agent hooks tell the running Rift what an agent is doing.
    if args.get(1).map(String::as_str) == Some("agent-event") {
        std::process::exit(agents::cli::run(&args[2..]));
    }
    // `rift upgrade [VERSION|--list|--check]`: self-upgrade from GitHub Releases.
    if args.get(1).map(String::as_str) == Some("upgrade") {
        std::process::exit(update::cli::run(&args[2..]));
    }
    // Headless scene renderer: no window, no event loop, no shell.
    if args.iter().any(|a| a == "--screenshot") {
        std::process::exit(screenshot::run(&args[1..]));
    }
    let mut it = args[1..].iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--version" | "-V" => {
                println!("rift {}", config::VERSION);
                return;
            }
            "--list-keybindings" => {
                let cfg = config::toml::load_config();
                print!("{}", app::keymap::Keymap::build(&cfg.input.keybindings).table());
                return;
            }
            "--help" | "-h" => {
                print_help();
                return;
            }
            // `rift --demo <name|list|FILE.cast>`: open with a tutorial playing.
            "--demo" => match it.next().map(String::as_str) {
                Some("list") => {
                    print!("{}", tools::tutorial::list_text());
                    return;
                }
                Some(name) if !name.is_empty() => {
                    if let Err(e) = tools::tutorial::set_startup(name) {
                        eprintln!("rift: {e}");
                        std::process::exit(2);
                    }
                }
                _ => {
                    eprintln!("--demo needs a NAME (try 'rift --demo list')");
                    std::process::exit(1);
                }
            },
            "--config" => match it.next() {
                Some(path) if !path.is_empty() => config::toml::set_config_path(path.into()),
                _ => {
                    eprintln!("--config needs a PATH");
                    std::process::exit(1);
                }
            },
            _ if arg.starts_with("--config=") && arg.len() > "--config=".len() => {
                config::toml::set_config_path(arg["--config=".len()..].into());
            }
            _ => {
                eprintln!("Unknown option: {arg}");
                eprintln!("Try 'rift --help'");
                std::process::exit(1);
            }
        }
    }

    env_logger::init();

    // Defensive headroom: every pane holds several fds (PTY master, reader and
    // writer dups), and leaked readers used to exhaust the macOS soft limit of
    // 256 until openpty failed and a new tab/split panicked (see pty.rs). The
    // reader now exits promptly, but claiming the hard limit is free insurance
    // against the same class of failure.
    #[cfg(unix)]
    raise_nofile_limit();

    let config = config::toml::load_config();
    config::set_osc52_policy(config.osc52);
    // Warm up system fallback font discovery off the main thread while the
    // primary font & event loop initialize.
    renderer::font::prewarm_fallbacks();
    log::info!("Theme: {}", config.theme_name);
    log::info!(
        "LLM: provider={}, model={}, enabled={}",
        config.llm.provider, config.llm.model, config.llm.enabled
    );

    let renderer = app::lifecycle::build_renderer(&config);

    let event_loop = EventLoop::new().unwrap();
    let proxy = event_loop.create_proxy();
    wake::init(proxy.clone());
    let startup_session = app::load_startup_session(&config);
    let initial_cwd = startup_session
        .as_ref()
        .and_then(|f| f.windows.first())
        .and_then(tools::session::initial_window_cwd);
    let mut wm = window::WindowManager::for_window(
        proxy,
        config.cols as usize,
        config.rows as usize,
        0,
        initial_cwd.as_deref(),
    );
    wm.set_scrollback_lines(config.scrollback_lines);

    // Look for local model servers (Ollama, LM Studio, ...) in the background
    // so the first-run prompt and the model picker already know the answer.
    if config.ai_consent != ai::consent::Consent::Declined {
        ai::local::discovery::start();
    }

    let mut app = app::App::new_with_session(
        config,
        renderer,
        wm,
        startup_session,
        initial_cwd.is_some(),
    );
    event_loop.run_app(&mut app).unwrap();
}

fn print_help() {
    let mk = config::mod_key();
    println!("rift {} — A cyberpunk terminal emulator built in Rust", config::VERSION);
    println!();
    println!("USAGE: rift [OPTIONS]");
    println!("       rift mcp          MCP stdio bridge to the running Rift (see README)");
    println!("       rift agent-event working|waiting|done|idle|error   report an AI agent's state (hooks)");
    println!("       rift upgrade [VERSION]   upgrade (or downgrade) from GitHub Releases, SHA-256 verified");
    println!("       rift upgrade --list | --check   list releases / check for a newer one");
    println!();
    println!("OPTIONS:");
    println!("  -h, --help       Print this help message");
    println!("  -V, --version    Print version");
    println!("  --list-keybindings  Print the effective keybinding table");
    println!("  --config PATH    Use custom config file");
    println!("  --demo NAME      Start with a tutorial playing (--demo list shows them; or a .cast file)");
    println!("  --screenshot SCENE|all --out DIR [--width 1600 --height 1000 --theme NAME]");
    println!("                   Render product screenshots offscreen (no window)");
    println!();
    println!("MCP (let Claude Code / Codex read terminal state; commands need your approval):");
    println!("  claude mcp add rift -- rift mcp");
    println!("  config: [mcp] enabled = true, allow_run = \"ask\" | \"never\"");
    println!();
    println!("CONFIG: ~/.config/rift/config.toml");
    println!();
    println!("KEY SHORTCUTS:");
    println!("  (see --list-keybindings for the full table; override in [keybindings])");
    println!("  {mk}+D              Split vertical (left/right)");
    println!("  {mk}+Shift+D        Split horizontal (up/down)");
    println!("  {mk}+N              New window (same directory)");
    println!("  {mk}+Shift+T        New tab");
    println!("  {mk}+Shift+W        Close pane/tab");
    println!("  {mk}+Shift+[/]      Switch tabs");
    println!("  {mk}+F              Search scrollback");
    println!("  {mk}+Shift+S        SSH connect");
    println!("  {mk}+Shift+A        AI assistant (LLM)");
    println!("  {mk}+Shift+H        HUD system dashboard");
    println!("  {mk}+Shift+Z        Time warp (history replay)");
    println!("  {mk}+Shift+E        File manager");
    println!("  {mk}+Shift+G        Git panel");
    println!("  Ctrl+Shift+1-6    Effects: CRT/Glitch/Neon/Matrix/Amber/Hologram (0 = off, +/- intensity)");
    println!("  {mk}+Shift+,        Preferences");
    println!("  {mk}+Shift+?        Welcome guide");
    println!("  {mk}+Q              Quit");
    println!();
    println!("FEATURES (compile-time):");
    println!("  --features gpu       Enable wgpu GPU rendering");
    println!("  --features webview   Enable embedded browser");
    println!("  --features plugins   Enable WASM plugin system");
}

/// Raise the soft `RLIMIT_NOFILE` to the hard limit (unix only).
///
/// Every pane owns several descriptors (PTY master, reader dup, writer dup),
/// so a terminal that has been open a while lives much closer to the fd
/// ceiling than a typical GUI app. macOS defaults to a soft limit of 256:
/// once reached, `openpty`/`spawn_command` fail and `Pty::spawn_with_env`
/// panics - the "crashes after using it a while" class of bug. This is only
/// headroom (the real fix is the reader-thread shutdown in pty.rs), but it is
/// free: the hard limit is typically thousands, and raising the soft limit up
/// to it needs no privileges.
#[cfg(unix)]
fn raise_nofile_limit() {
    /// Cap soft RLIMIT_NOFILE instead of adopting `RLIM_INFINITY` (which fails
    /// with `EINVAL` on older macOS kernels and slows legacy close-all-fds loops
    /// inherited by child shells).
    const TARGET_NOFILE: libc::rlim_t = 65536;
    /// macOS `<sys/syslimits.h>` `OPEN_MAX` (10240): maximum accepted soft
    /// `RLIMIT_NOFILE` on macOS kernels that reject higher values with `EINVAL`.
    const OPEN_MAX_FALLBACK: libc::rlim_t = 10240;

    let fmt = |v: libc::rlim_t| if v == libc::RLIM_INFINITY { "unlimited".to_string() } else { v.to_string() };
    // SAFETY: getrlimit/setrlimit only read/write this process's own resource
    // limits; `lim` is a plain stack struct of exactly the layout libc expects,
    // and both calls cannot touch memory beyond it.
    unsafe {
        let mut lim = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) != 0 {
            log::warn!("getrlimit(RLIMIT_NOFILE) failed: {}", std::io::Error::last_os_error());
            return;
        }
        let target = lim.rlim_max.min(TARGET_NOFILE);
        if lim.rlim_cur >= target {
            log::info!("RLIMIT_NOFILE already sufficient ({})", fmt(lim.rlim_cur));
            return;
        }
        let old = lim.rlim_cur;
        lim.rlim_cur = target;
        if libc::setrlimit(libc::RLIMIT_NOFILE, &lim) == 0 {
            log::info!("RLIMIT_NOFILE soft limit: {} -> {}", fmt(old), fmt(lim.rlim_cur));
            return;
        }
        let first_err = std::io::Error::last_os_error();
        let fallback = OPEN_MAX_FALLBACK.min(lim.rlim_max);
        if fallback > old && fallback < target {
            lim.rlim_cur = fallback;
            if libc::setrlimit(libc::RLIMIT_NOFILE, &lim) == 0 {
                log::info!("RLIMIT_NOFILE soft limit: {} -> {} (OPEN_MAX fallback)", fmt(old), fmt(lim.rlim_cur));
                return;
            }
        }
        log::warn!("setrlimit(RLIMIT_NOFILE -> {}) failed: {first_err}", fmt(target));
    }
}
