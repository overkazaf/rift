use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const BOX_INNER_WIDTH: usize = 50;

pub fn generate_splash(_cols: usize, _rows: usize) -> String {
    let os_name = format!("{} / {}", std::env::consts::OS, std::env::consts::ARCH);
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "unknown".into());
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "unknown".into());
    let uptime = get_uptime().unwrap_or_else(|| "N/A".into());
    render_splash_box(&os_name, &user, &shell, &uptime)
}

fn render_splash_box(os_name: &str, user: &str, shell: &str, uptime: &str) -> String {
    let green = "\x1b[32m";
    let cyan = "\x1b[36m";
    let yellow = "\x1b[33m";
    let dim = "\x1b[90m";
    let bold = "\x1b[1m";
    let reset = "\x1b[0m";

    let logo = [
        "  ██████╗ ██╗███████╗████████╗",
        "  ██╔══██╗██║██╔════╝╚══██╔══╝",
        "  ██████╔╝██║█████╗     ██║   ",
        "  ██╔══██╗██║██╔══╝     ██║   ",
        "  ██║  ██║██║██║        ██║   ",
        "  ╚═╝  ╚═╝╚═╝╚═╝        ╚═╝   ",
    ];

    let mut out = String::with_capacity(2048);

    out.push_str("\r\n");
    out.push_str(&format!("{dim}  ┌──────────────────────────────────────────────────┐{reset}\r\n"));
    out.push_str(&format!("{dim}  │{reset}                                                  {dim}│{reset}\r\n"));

    for line in &logo {
        let fitted = truncate_to_width(line, BOX_INNER_WIDTH - 2);
        let pad = (BOX_INNER_WIDTH - 2).saturating_sub(UnicodeWidthStr::width(fitted.as_str()));
        out.push_str(&format!(
            "{dim}  │{reset} {bold}{green}{fitted}{reset}{} {dim}│{reset}\r\n",
            " ".repeat(pad)
        ));
    }

    out.push_str(&format!("{dim}  │{reset}                                                  {dim}│{reset}\r\n"));

    let version_line = format!("RIFT v{} · Rust Terminal Emulator", env!("CARGO_PKG_VERSION"));
    let version_fitted = truncate_to_width(&version_line, BOX_INNER_WIDTH - 4);
    let version_pad =
        (BOX_INNER_WIDTH - 4).saturating_sub(UnicodeWidthStr::width(version_fitted.as_str()));
    out.push_str(&format!(
        "{dim}  │{reset}  {bold}{green}{version_fitted}{reset}{}  {dim}│{reset}\r\n",
        " ".repeat(version_pad)
    ));

    out.push_str(&format!("{dim}  │{reset}                                                  {dim}│{reset}\r\n"));

    let info_lines = [
        ("OS", os_name),
        ("User", user),
        ("Shell", shell),
        ("Term", "rift"),
        ("Uptime", uptime),
    ];
    for (label, value) in &info_lines {
        let content = truncate_to_width(&format!("{label}: {value}"), BOX_INNER_WIDTH - 4);
        let pad = (BOX_INNER_WIDTH - 4).saturating_sub(UnicodeWidthStr::width(content.as_str()));
        out.push_str(&format!(
            "{dim}  │{reset}  {cyan}{content}{reset}{}  {dim}│{reset}\r\n",
            " ".repeat(pad)
        ));
    }

    out.push_str(&format!("{dim}  │{reset}                                                  {dim}│{reset}\r\n"));

    let shortcuts = [
        ("Ctrl+Shift+R", "Toggle Recording"),
        ("Ctrl+Shift+1", "CRT Effect"),
        ("Ctrl+Shift+E", "Codec Toolkit"),
        ("Ctrl+Shift+H", "Hex Viewer"),
    ];
    for (key, desc) in &shortcuts {
        let key_w = UnicodeWidthStr::width(*key);
        let desc_budget = (BOX_INNER_WIDTH - 4).saturating_sub(key_w + 2);
        let desc_fitted = truncate_to_width(desc, desc_budget);
        let used = key_w + 2 + UnicodeWidthStr::width(desc_fitted.as_str());
        let pad = (BOX_INNER_WIDTH - 4).saturating_sub(used);
        out.push_str(&format!(
            "{dim}  │{reset}  {yellow}{key}{reset}  {dim}{desc_fitted}{reset}{}  {dim}│{reset}\r\n",
            " ".repeat(pad)
        ));
    }

    out.push_str(&format!("{dim}  │{reset}                                                  {dim}│{reset}\r\n"));
    out.push_str(&format!("{dim}  └──────────────────────────────────────────────────┘{reset}\r\n"));
    out.push_str("\r\n");

    out
}

fn truncate_to_width(s: &str, max_width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > max_width {
            break;
        }
        used += w;
        out.push(c);
    }
    out
}

fn get_uptime() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(content) = std::fs::read_to_string("/proc/uptime") {
            if let Some(secs_str) = content.split_whitespace().next() {
                if let Ok(secs) = secs_str.parse::<f64>() {
                    return Some(format_duration(secs as u64));
                }
            }
        }
        None
    }

    #[cfg(target_os = "macos")]
    {
        // Query kern.boottime directly via libc::sysctlbyname without spawning
        // a synchronous `sysctl` subprocess on the UI thread.
        let mut tv: libc::timeval = unsafe { std::mem::zeroed() };
        let mut size = std::mem::size_of::<libc::timeval>();
        let name = b"kern.boottime\0";
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr() as *const libc::c_char,
                (&mut tv as *mut libc::timeval).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc == 0 && tv.tv_sec > 0 {
            let boot_sec = tv.tv_sec as u64;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs();
            return Some(format_duration(now.saturating_sub(boot_sec)));
        }
        None
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

fn format_duration(total_secs: u64) -> String {
    let days = total_secs / 86400;
    let hours = (total_secs % 86400) / 3600;
    let mins = (total_secs % 3600) / 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip_ansi(s: &str) -> String {
        let mut out = String::new();
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                for esc in chars.by_ref() {
                    if esc.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn splash_uses_rift_branding_current_version_and_aligned_cjk_borders() {
        let splash = render_splash_box(
            "macos / aarch64",
            "张三_developer_with_a_very_long_username_for_overflow_check",
            "/opt/homebrew/bin/zsh",
            "3d 4h 12m",
        );
        assert!(splash.contains("RIFT"));
        assert!(splash.contains(env!("CARGO_PKG_VERSION")));
        assert!(!splash.contains("RTERM"));
        assert!(!splash.contains("v0.3.0"));

        let expected_width = 2 + 1 + BOX_INNER_WIDTH + 1; // "  │" + 50 cells + "│"
        for raw_line in splash.split("\r\n").filter(|l| !l.is_empty()) {
            let plain = strip_ansi(raw_line);
            assert_eq!(
                UnicodeWidthStr::width(plain.as_str()),
                expected_width,
                "misaligned splash box row: {plain:?}"
            );
        }
    }
}
