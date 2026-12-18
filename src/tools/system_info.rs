use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::tools::bg_cmd::{run_spec_cancel, BgTask, CmdSpec};

const SYSINFO_TIMEOUT: Duration = Duration::from_secs(5);

pub struct SystemInfo {
    pub visible: bool,
    info: Vec<(String, String)>,
    cwd: Option<PathBuf>,
    task: BgTask<Vec<(String, String)>>,
}

impl Default for SystemInfo {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemInfo {
    pub fn new() -> Self {
        Self {
            visible: false,
            info: Vec::new(),
            cwd: None,
            task: BgTask::new(),
        }
    }

    /// Set the working directory shown in the CWD row (typically the active
    /// pane's CWD).
    pub fn set_cwd(&mut self, cwd: Option<PathBuf>) {
        self.cwd = cwd;
    }

    pub fn is_loading(&self) -> bool {
        self.task.is_loading()
    }

    /// Cancel any in-flight background system-info refresh.
    pub fn cancel(&mut self) {
        self.task.cancel();
    }

    pub fn toggle(&mut self) {
        self.visible = !self.visible;
        if self.visible {
            self.refresh();
        } else {
            self.task.cancel();
        }
    }

    /// Collect system information asynchronously. Populates cheap in-process
    /// fields immediately when empty and queries subprocess-backed facts
    /// (`hostname`, `sysctl`, `uptime`) on a background thread.
    pub fn refresh(&mut self) {
        if self.info.is_empty() {
            self.info = collect_fast(self.cwd.as_deref());
        }
        let cwd = self.cwd.clone();
        self.task.spawn("system-info", true, move |cancel| {
            collect_full(cwd.as_deref(), cancel)
        });
    }

    /// Adopt completed background results. Returns `true` when state changed.
    pub fn poll_async(&mut self) -> bool {
        let Some(info) = self.task.poll() else {
            return false;
        };
        self.info = info;
        true
    }

    pub fn handle_key(&mut self, key: SysInfoKey) {
        match key {
            SysInfoKey::Escape => {
                self.visible = false;
                self.task.cancel();
            }
        }
    }

    pub fn render(
        &self,
        buffer: &mut [u32],
        width: usize,
        height: usize,
        font: &mut crate::renderer::font::FontManager,
        theme: &crate::config::Theme,
    ) {
        use crate::ui::kit::{Ctx, PanelSpec, Tokens};
        if !self.visible {
            return;
        }
        let tk = Tokens::new(theme, font.cell_width, font.cell_height);
        let mut cx = Ctx::new(buffer, width, height, font, &tk);
        cx.backdrop(tk.backdrop);

        let want = cx.title_h() + cx.footer_h() + 2 * tk.sp.md + self.info.len().max(3) * tk.row_h;
        let rect = cx.centered_cols(60, want.min(height.saturating_sub(2 * tk.sp.xl)));
        let sub = if self.is_loading() { "refreshing..." } else { "this machine" };
        let spec = PanelSpec::new("System Info").sub(sub).hints(&[("Esc", "close")]);
        let body = cx.panel(rect, &spec);
        let vis = cx.rows_fit(body.h);
        for (i, (key, val)) in self.info.iter().take(vis).enumerate() {
            cx.kv(body.x, body.y + i * tk.row_h, body.w, 10, key, val, None);
        }
    }
}

pub enum SysInfoKey {
    Escape,
}

fn collect_fast(cwd: Option<&Path>) -> Vec<(String, String)> {
    let mut info = Vec::new();
    info.push(("OS".into(), format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)));
    info.push(("User".into(), std::env::var("USER").unwrap_or_else(|_| "?".into())));
    info.push(("Shell".into(), std::env::var("SHELL").unwrap_or_else(|_| "?".into())));
    info.push(("Terminal".into(), format!("rift v{}", crate::config::VERSION)));
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0);
    info.push(("Cores".into(), format!("{cores}")));
    if let Some(home) = dirs::home_dir() {
        info.push(("Home".into(), home.display().to_string()));
    }
    if let Some(dir) = cwd.map(Path::to_path_buf).or_else(|| std::env::current_dir().ok()) {
        info.push(("CWD".into(), dir.display().to_string()));
    }
    info.push(("TERM".into(), std::env::var("TERM").unwrap_or_else(|_| "?".into())));
    info
}

fn collect_full(cwd: Option<&Path>, cancel: &AtomicBool) -> Vec<(String, String)> {
    let mut info = Vec::new();
    info.push(("OS".into(), format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)));
    info.push(("Host".into(), run_cmd("hostname", &["-s"], cancel).unwrap_or_else(|| "?".into())));
    info.push(("User".into(), std::env::var("USER").unwrap_or_else(|_| "?".into())));
    info.push(("Shell".into(), std::env::var("SHELL").unwrap_or_else(|_| "?".into())));
    info.push(("Terminal".into(), format!("rift v{}", crate::config::VERSION)));

    #[cfg(target_os = "macos")]
    {
        if let Some(cpu) = run_cmd("sysctl", &["-n", "machdep.cpu.brand_string"], cancel) {
            info.push(("CPU".into(), cpu));
        }
        if let Some(mem) = run_cmd("sysctl", &["-n", "hw.memsize"], cancel) {
            if let Ok(bytes) = mem.parse::<u64>() {
                info.push(("Memory".into(), format!("{:.0} GB", bytes as f64 / 1_073_741_824.0)));
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(cpuinfo) = std::fs::read_to_string("/proc/cpuinfo") {
            if let Some(line) = cpuinfo.lines().find(|l| l.starts_with("model name")) {
                if let Some(name) = line.split(':').nth(1) {
                    info.push(("CPU".into(), name.trim().to_string()));
                }
            }
        }
        if let Ok(mem) = std::fs::read_to_string("/proc/meminfo") {
            if let Some(line) = mem.lines().next() {
                if let Some(kb_str) = line.split_whitespace().nth(1) {
                    if let Ok(kb) = kb_str.parse::<u64>() {
                        info.push(("Memory".into(), format!("{:.0} GB", kb as f64 / 1_048_576.0)));
                    }
                }
            }
        }
    }

    info.push(("Uptime".into(), crate::tools::hud::get_uptime_str_cancel(Some(cancel))));

    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0);
    info.push(("Cores".into(), format!("{cores}")));

    if let Some(home) = dirs::home_dir() {
        info.push(("Home".into(), home.display().to_string()));
    }

    if let Some(dir) = cwd.map(Path::to_path_buf).or_else(|| std::env::current_dir().ok()) {
        info.push(("CWD".into(), dir.display().to_string()));
    }

    info.push(("TERM".into(), std::env::var("TERM").unwrap_or_else(|_| "?".into())));
    info
}

fn run_cmd(cmd: &str, args: &[&str], cancel: &AtomicBool) -> Option<String> {
    let spec = CmdSpec::new(cmd)
        .args(args.iter().copied())
        .timeout(SYSINFO_TIMEOUT);
    let out = run_spec_cancel(&spec, Some(cancel)).ok()?;
    if out.success {
        Some(out.stdout_str().trim().to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_populates_fast_fields_immediately_and_uses_set_cwd() {
        let mut si = SystemInfo::new();
        si.set_cwd(Some(PathBuf::from("/tmp")));
        si.toggle();
        assert!(si.visible);
        assert!(si.info.iter().any(|(k, v)| k == "CWD" && v == "/tmp"));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !si.poll_async() {
            assert!(std::time::Instant::now() < deadline, "system_info refresh did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!si.is_loading());
        assert!(si.info.iter().any(|(k, v)| k == "CWD" && v == "/tmp"));
    }
}
