use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::tools::bg_cmd::BgTask;

pub struct FileManager {
    pub visible: bool,
    entries: Vec<FileEntry>,
    selected: usize,
    cwd: PathBuf,
    scroll: usize,
    error: Option<String>,
    task: BgTask<(PathBuf, Result<Vec<FileEntry>, String>)>,
}

struct FileEntry {
    name: String,
    is_dir: bool,
    size: u64,
}

impl Default for FileManager {
    fn default() -> Self {
        Self::new()
    }
}

impl FileManager {
    pub fn new() -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        Self {
            visible: false,
            entries: Vec::new(),
            selected: 0,
            cwd,
            scroll: 0,
            error: None,
            task: BgTask::new(),
        }
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn is_loading(&self) -> bool {
        self.task.is_loading()
    }

    /// Cancel any in-flight background directory scan.
    pub fn cancel(&mut self) {
        self.task.cancel();
    }

    /// Update the directory shown by the file manager (typically the active
    /// pane's CWD). When hidden, records `self.cwd = dir` without synchronous
    /// `is_dir()` disk I/O on the UI thread; directory validation runs
    /// asynchronously in [`refresh_async`].
    pub fn set_cwd(&mut self, cwd: Option<PathBuf>) {
        let Some(dir) = cwd else { return };
        if self.visible {
            self.refresh_dir(dir, false);
        } else {
            self.cwd = dir;
        }
    }

    /// Open the file manager rooted at `cwd` (non-blocking; scans on a `BgTask`).
    pub fn open_in_dir(&mut self, cwd: PathBuf) {
        self.visible = true;
        self.refresh_dir(cwd, true);
    }

    pub fn toggle(&mut self) {
        self.visible = !self.visible;
        if self.visible {
            self.refresh_async();
        } else {
            self.task.cancel();
        }
    }

    /// Kick off an asynchronous directory validation and listing for `self.cwd`.
    /// Never blocks the UI thread; call [`poll_async`] to adopt finished results.
    pub fn refresh_async(&mut self) {
        let dir = self.cwd.clone();
        self.refresh_dir(dir, true);
    }

    pub fn refresh(&mut self) {
        self.refresh_async();
    }

    fn refresh_dir(&mut self, dir: PathBuf, show_err: bool) {
        self.error = None;
        self.task.spawn("file-manager", true, move |cancel| {
            let res = scan_dir(&dir, cancel);
            if !show_err && res.is_err() {
                // Silent ignore for speculative `set_cwd` on non-existent dirs.
                return (dir, Err(String::new()));
            }
            (dir, res)
        });
    }

    /// Adopt completed background directory listing. Returns `true` when state changed.
    pub fn poll_async(&mut self) -> bool {
        let Some((dir, res)) = self.task.poll() else {
            return false;
        };
        match res {
            Ok(entries) => {
                self.cwd = dir;
                self.entries = entries;
                self.error = None;
                self.selected = 0;
                self.scroll = 0;
            }
            Err(err) if err.is_empty() => {
                // Speculative `set_cwd` onto a non-existent path: keep current dir.
            }
            Err(err) => {
                self.cwd = dir;
                self.entries.clear();
                if self.cwd.parent().is_some() {
                    self.entries.push(FileEntry {
                        name: "..".into(),
                        is_dir: true,
                        size: 0,
                    });
                }
                self.error = Some(err);
                self.selected = 0;
                self.scroll = 0;
            }
        }
        true
    }

    pub fn handle_key(&mut self, key: FileManagerKey) -> Option<FileManagerAction> {
        let _ = self.poll_async();
        match key {
            FileManagerKey::Escape => {
                self.visible = false;
                self.task.cancel();
                None
            }
            FileManagerKey::Up => {
                self.selected = self.selected.saturating_sub(1);
                None
            }
            FileManagerKey::Down => {
                if self.selected + 1 < self.entries.len() {
                    self.selected += 1;
                }
                None
            }
            FileManagerKey::Enter => {
                if let Some(entry) = self.entries.get(self.selected) {
                    if entry.is_dir {
                        let next = if entry.name == ".." {
                            self.cwd.parent().map(Path::to_path_buf).unwrap_or_else(|| self.cwd.clone())
                        } else {
                            self.cwd.join(&entry.name)
                        };
                        self.refresh_dir(next, true);
                        None
                    } else {
                        let path = self.cwd.join(&entry.name).display().to_string();
                        Some(FileManagerAction::OpenFile(path))
                    }
                } else {
                    None
                }
            }
            FileManagerKey::Char('r') => {
                self.refresh();
                None
            }
            FileManagerKey::Char(_) => None,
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
        use crate::ui::kit::{center_scroll, Ctx, ListItem, PanelSpec, Side, Tokens, Tone};
        if !self.visible {
            return;
        }
        let tk = Tokens::new(theme, font.cell_width, font.cell_height);
        let mut cx = Ctx::new(buffer, width, height, font, &tk);

        let panel_w = (width * 3 / 10).max(28 * tk.cw);
        let rect = cx.side_panel(Side::Left, panel_w).inset(tk.sp.sm, tk.sp.sm);
        let dir_name = self
            .cwd
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.cwd.display().to_string());
        let (count, badge_tone) = if self.is_loading() {
            ("loading".to_string(), Tone::Accent)
        } else if self.error.is_some() {
            ("error".to_string(), Tone::Danger)
        } else {
            (format!("{} items", self.entries.len()), Tone::Neutral)
        };
        let spec = PanelSpec::new("Files")
            .sub(&dir_name)
            .badge(&count, badge_tone)
            .hints(&[("Up/Down", "move"), ("Enter", "open"), ("r", "refresh"), ("Esc", "close")]);
        let body = cx.panel(rect, &spec);

        if let Some(ref err) = self.error {
            cx.empty_state(body, "Cannot read directory", err);
            return;
        }
        if self.entries.is_empty() {
            if self.is_loading() {
                cx.empty_state(body, "Loading directory...", "Scanning files in background");
            } else {
                cx.empty_state(body, "Empty directory", "");
            }
            return;
        }
        let labels: Vec<String> = self
            .entries
            .iter()
            .map(|e| if e.is_dir && e.name != ".." { format!("{}/", e.name) } else { e.name.clone() })
            .collect();
        let sizes: Vec<String> = self
            .entries
            .iter()
            .map(|e| if !e.is_dir && e.size > 0 { format_size(e.size) } else { String::new() })
            .collect();
        let items: Vec<ListItem> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let it = ListItem::new(&labels[i]).meta(&sizes[i]);
                if e.is_dir { it.tone(Tone::Accent) } else { it }
            })
            .collect();
        let vis = cx.rows_fit(body.h);
        let scroll = center_scroll(self.selected, items.len(), vis);
        cx.list(body, &items, Some(self.selected), scroll, None);
    }
}

pub enum FileManagerKey {
    Up,
    Down,
    Enter,
    Escape,
    Char(char),
}

pub enum FileManagerAction {
    OpenFile(String),
}

fn scan_dir(dir: &Path, cancel: &AtomicBool) -> Result<Vec<FileEntry>, String> {
    let read_dir = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut entries = Vec::new();
    if dir.parent().is_some() {
        entries.push(FileEntry {
            name: "..".into(),
            is_dir: true,
            size: 0,
        });
    }

    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for (idx, entry) in read_dir.flatten().enumerate() {
        if idx & 0x3F == 0 && cancel.load(Ordering::Relaxed) {
            return Err(String::new());
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let meta = entry.metadata().or_else(|_| entry.path().symlink_metadata()).ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let size = meta.as_ref().map_or(0, |m| m.len());
        let fe = FileEntry { name, is_dir, size };
        if is_dir {
            dirs.push(fe);
        } else {
            files.push(fe);
        }
    }

    dirs.sort_by_key(|a| a.name.to_lowercase());
    files.sort_by_key(|a| a.name.to_lowercase());
    entries.extend(dirs);
    entries.extend(files);
    Ok(entries)
}

fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{}B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.0}K", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1}M", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1}G", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_in_dir_lists_dirs_before_files_and_opens_file() {
        let dir = std::env::temp_dir().join(format!("rift-fm-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("alpha.txt"), b"hi").unwrap();
        std::fs::write(dir.join(".hidden"), b"x").unwrap();

        let mut fm = FileManager::new();
        assert!(!fm.visible);
        assert!(fm.entries.is_empty(), "new() should not scan disk eagerly");

        fm.open_in_dir(dir.clone());
        assert!(fm.visible);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !fm.poll_async() {
            assert!(std::time::Instant::now() < deadline, "file manager scan timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(fm.cwd(), dir.as_path());
        assert!(fm.error.is_none());
        let names: Vec<&str> = fm.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "sub", "alpha.txt"]);

        // Navigate down twice to alpha.txt and open it.
        fm.handle_key(FileManagerKey::Down);
        fm.handle_key(FileManagerKey::Down);
        let act = fm.handle_key(FileManagerKey::Enter);
        match act {
            Some(FileManagerAction::OpenFile(p)) => assert!(p.ends_with("alpha.txt")),
            None => panic!("expected OpenFile"),
        }

        // Non-existent dir is ignored by set_cwd.
        fm.set_cwd(Some(dir.join("does-not-exist")));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while fm.is_loading() {
            let _ = fm.poll_async();
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(fm.cwd(), dir.as_path());

        // Explicit open_in_dir on missing dir surfaces an error instead of silent empty.
        fm.open_in_dir(dir.join("missing-dir"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !fm.poll_async() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(fm.error.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_cwd_when_hidden_does_not_stat_synchronously_and_validates_in_refresh_async() {
        let mut fm = FileManager::new();
        assert!(!fm.visible);
        let unvalidated = std::env::temp_dir().join(format!(
            "rift-fm-hidden-unvalidated-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&unvalidated);

        // Must store `cwd` directly without calling `is_dir()` (which would reject a non-existent path)
        // and without spawning background work while hidden.
        fm.set_cwd(Some(unvalidated.clone()));
        assert_eq!(fm.cwd(), unvalidated.as_path());
        assert!(!fm.is_loading());

        // Async validation runs only when `refresh_async` / `toggle` is triggered.
        fm.visible = true;
        fm.refresh_async();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !fm.poll_async() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(fm.error.is_some());
    }
}
