//! Shell integration: embedded zsh/bash/fish scripts that make the shell emit
//! OSC 133 (semantic prompts) and OSC 7 (cwd), plus the logic that injects
//! them when spawning the user's shell. Injection never touches user rc files:
//!
//! * zsh  - `ZDOTDIR` points at our dir; its `.zshenv` restores the user's
//!   `ZDOTDIR`, sources their real `.zshenv`, then loads the hooks.
//! * bash - `bash --rcfile <rift.bash>`; it sources the user's profile/bashrc
//!   first, then installs `PROMPT_COMMAND` / `PS0` / DEBUG hooks.
//! * fish - `fish --login --init-command 'source <rift.fish>'`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use portable_pty::CommandBuilder;

const ZSH_ZSHENV: &str = include_str!("zsh/zshenv");
const ZSH_HOOKS: &str = include_str!("zsh/rift-integration.zsh");
const BASH_RC: &str = include_str!("bash/rift.bash");
const FISH_INIT: &str = include_str!("fish/rift.fish");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    Zsh,
    Bash,
    Fish,
}

impl Shell {
    /// Detect from a shell path such as `$SHELL` (`/bin/zsh` -> Zsh).
    pub fn detect(shell_path: &str) -> Option<Shell> {
        match Path::new(shell_path).file_name()?.to_str()?.trim_start_matches('-') {
            "zsh" => Some(Shell::Zsh),
            "bash" => Some(Shell::Bash),
            "fish" => Some(Shell::Fish),
            _ => None,
        }
    }
}

/// `$XDG_CONFIG_HOME/rift/shell` or `~/.config/rift/shell`.
pub fn shell_dir() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(x) => PathBuf::from(x),
        None => dirs::home_dir()?.join(".config"),
    };
    Some(base.join("rift").join("shell"))
}

fn write_if_changed(path: &Path, content: &str) -> std::io::Result<()> {
    if std::fs::read_to_string(path).map(|c| c == content).unwrap_or(false) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Write-then-rename so a concurrently spawning shell never reads a partial file.
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path)
}

/// Write the embedded scripts under [`shell_dir`]. Idempotent and cheap.
pub fn install_scripts(dir: &Path) -> std::io::Result<()> {
    write_if_changed(&dir.join("zsh").join(".zshenv"), ZSH_ZSHENV)?;
    write_if_changed(&dir.join("zsh").join("rift-integration.zsh"), ZSH_HOOKS)?;
    write_if_changed(&dir.join("bash").join("rift.bash"), BASH_RC)?;
    write_if_changed(&dir.join("fish").join("rift.fish"), FISH_INIT)?;
    Ok(())
}

/// Install scripts into [`shell_dir`], caching the successfully installed
/// directory so repeated pane spawns don't re-write files, without permanently
/// caching transient failures (e.g. a previously read-only config path).
fn installed_dir() -> Option<PathBuf> {
    static CACHED: Mutex<Option<PathBuf>> = Mutex::new(None);
    let dir = shell_dir()?;
    let mut guard = CACHED.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref() == Some(&dir) {
        return Some(dir);
    }
    match install_scripts(&dir) {
        Ok(()) => {
            *guard = Some(dir.clone());
            Some(dir)
        }
        Err(e) => {
            log::warn!("shell integration: cannot write {}: {e}", dir.display());
            None
        }
    }
}

/// Build the command that launches the user's shell, with integration
/// injected unless `RIFT_NO_SHELL_INTEGRATION` is set or the shell is unknown.
pub fn build_shell_command() -> CommandBuilder {
    let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty());
    let kind = shell.as_deref().and_then(Shell::detect);
    let disabled = std::env::var_os("RIFT_NO_SHELL_INTEGRATION").is_some();
    let dir = if disabled || kind.is_none() { None } else { installed_dir() };
    build_shell_command_for(shell.as_deref(), dir.as_deref())
}

fn build_shell_command_for(shell: Option<&str>, dir: Option<&Path>) -> CommandBuilder {
    let kind = shell.and_then(Shell::detect);
    let mut cmd = match (kind, dir, shell) {
        (Some(Shell::Bash), Some(dir), Some(path)) => {
            let mut c = CommandBuilder::new(path);
            c.arg("--rcfile");
            c.arg(dir.join("bash").join("rift.bash"));
            c.arg("-i");
            c
        }
        (Some(Shell::Fish), Some(dir), Some(path)) => {
            let mut c = CommandBuilder::new(path);
            c.arg("--login");
            c.arg("--init-command");
            c.arg(format!("source {}", fish_quote(&dir.join("fish").join("rift.fish"))));
            c
        }
        // Zsh (with or without integration) and disabled/failed bash/fish:
        // honor `$SHELL` explicitly as a login shell instead of falling back
        // to `new_default_prog()` (which ignores `$SHELL` via passwd lookup).
        (Some(Shell::Zsh | Shell::Bash | Shell::Fish), _, Some(path)) => {
            let mut c = CommandBuilder::new(path);
            c.arg("-l");
            c
        }
        // Any other configured `$SHELL` (e.g. /bin/sh, nu, tcsh): launch it directly.
        (_, _, Some(path)) => CommandBuilder::new(path),
        // `$SHELL` unset/empty: fall back to the OS account's default login shell.
        _ => CommandBuilder::new_default_prog(),
    };

    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "rift");
    cmd.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));

    if let (Some(Shell::Zsh), Some(dir)) = (kind, dir) {
        let zdir = dir.join("zsh");
        let orig = std::env::var("ZDOTDIR").unwrap_or_default();
        cmd.env("RIFT_ORIG_ZDOTDIR", orig);
        cmd.env("RIFT_SHELL_DIR", &zdir);
        cmd.env("ZDOTDIR", &zdir);
    }
    if dir.is_some() {
        cmd.env("RIFT_SHELL_INTEGRATION", "1");
    }
    cmd
}

fn fish_quote(p: &Path) -> String {
    format!("'{}'", p.display().to_string().replace('\\', "\\\\").replace('\'', "\\'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_shells() {
        assert_eq!(Shell::detect("/bin/zsh"), Some(Shell::Zsh));
        assert_eq!(Shell::detect("/usr/local/bin/bash"), Some(Shell::Bash));
        assert_eq!(Shell::detect("/opt/homebrew/bin/fish"), Some(Shell::Fish));
        assert_eq!(Shell::detect("-zsh"), Some(Shell::Zsh));
        assert_eq!(Shell::detect("/bin/sh"), None);
    }

    #[test]
    fn scripts_install_idempotently() {
        let dir = std::env::temp_dir().join(format!("rift-si-test-{}", std::process::id()));
        install_scripts(&dir).unwrap();
        install_scripts(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("zsh/.zshenv")).unwrap(), ZSH_ZSHENV);
        assert!(dir.join("bash/rift.bash").exists());
        assert!(dir.join("fish/rift.fish").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fish_quoting() {
        assert_eq!(fish_quote(Path::new("/a b/it's")), "'/a b/it\\'s'");
    }

    #[test]
    fn fish_integration_unescapes_slashes_in_osc7() {
        // `string escape --style=url` encodes `/` as `%2F`; rift.fish must restore
        // `/` so `parse_file_uri` sees `file://host/path`.
        assert!(
            FISH_INIT.contains("string replace") && FISH_INIT.contains("%2f"),
            "rift.fish must unescape %2F to / for OSC 7"
        );
    }

    #[test]
    fn fish_escape_preserves_multiline_via_string_collect() {
        assert!(
            FISH_INIT.contains("string collect") && FISH_INIT.contains("\"$s\""),
            "rift.fish __rift_escape must use string collect and quoted \"$s\""
        );
    }

    #[test]
    fn bash_and_zsh_scripts_preserve_pipestatus_and_resize_hooks() {
        assert!(BASH_RC.contains("PIPESTATUS[@]"));
        assert!(BASH_RC.contains("local LC_ALL=C"));
        assert!(BASH_RC.contains("_rift_cmd_started=1"));
        assert!(ZSH_HOOKS.contains("pipestatus"));
        assert!(ZSH_HOOKS.contains("COLUMNS"));

        // Verify bash syntax with `bash -n` when bash is available on the host.
        let bash = ["/bin/bash", "/usr/bin/bash"]
            .into_iter()
            .find(|p| Path::new(p).exists());
        if let Some(bash) = bash {
            let dir = std::env::temp_dir().join(format!("rift-bash-check-{}", std::process::id()));
            install_scripts(&dir).unwrap();
            let st = std::process::Command::new(bash)
                .arg("-n")
                .arg(dir.join("bash").join("rift.bash"))
                .status()
                .expect("bash -n");
            let _ = std::fs::remove_dir_all(&dir);
            assert!(st.success(), "rift.bash failed syntax check");
        }
    }

    #[test]
    fn build_shell_command_honors_shell_env_when_integration_disabled_or_failed() {
        // Integration disabled or script install failed (`dir = None`):
        // must launch `$SHELL` instead of `new_default_prog()`.
        let bash_cmd = build_shell_command_for(Some("/bin/bash"), None);
        let argv = bash_cmd.get_argv();
        assert_eq!(argv.first().and_then(|s| s.to_str()), Some("/bin/bash"));
        assert!(argv.iter().any(|s| s.to_str() == Some("-l")));

        let fish_cmd = build_shell_command_for(Some("/opt/homebrew/bin/fish"), None);
        assert_eq!(fish_cmd.get_argv().first().and_then(|s| s.to_str()), Some("/opt/homebrew/bin/fish"));

        let sh_cmd = build_shell_command_for(Some("/bin/sh"), None);
        assert_eq!(sh_cmd.get_argv().first().and_then(|s| s.to_str()), Some("/bin/sh"));
        assert!(!sh_cmd.get_argv().iter().any(|s| s.to_str() == Some("-l")));
    }
}
