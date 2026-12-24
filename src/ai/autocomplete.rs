use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

#[derive(Default)]
struct SharedIndex {
    path_commands: Vec<String>,
    history: Vec<String>,
}

static SHARED_INDEX: OnceLock<Arc<RwLock<SharedIndex>>> = OnceLock::new();

fn shared_index() -> Arc<RwLock<SharedIndex>> {
    Arc::clone(SHARED_INDEX.get_or_init(|| {
        let index = Arc::new(RwLock::new(SharedIndex::default()));
        let bg = Arc::clone(&index);
        let _ = std::thread::Builder::new()
            .name("autocomplete-index".into())
            .spawn(move || {
                let path_commands = scan_path_entries();
                let history = load_history_entries();
                if let Ok(mut guard) = bg.write() {
                    guard.path_commands = path_commands;
                    guard.history = history;
                }
                crate::wake::wake();
            });
        index
    }))
}

pub struct Autocomplete {
    index: Arc<RwLock<SharedIndex>>,
    command_hints: HashMap<&'static str, &'static str>,
    suggestions: Vec<Suggestion>,
    selected: usize,
    pub visible: bool,
    input_buffer: String,
}

pub struct Suggestion {
    pub text: String,
    pub kind: SuggestionKind,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionKind {
    Command,
    File,
    Directory,
    History,
}

impl Autocomplete {
    pub fn new() -> Self {
        let mut ac = Self {
            index: shared_index(),
            command_hints: HashMap::new(),
            suggestions: Vec::new(),
            selected: 0,
            visible: false,
            input_buffer: String::new(),
        };
        ac.load_builtin_hints();
        ac
    }

    #[cfg(test)]
    fn with_index(path_commands: Vec<String>, history: Vec<String>) -> Self {
        let mut ac = Self {
            index: Arc::new(RwLock::new(SharedIndex { path_commands, history })),
            command_hints: HashMap::new(),
            suggestions: Vec::new(),
            selected: 0,
            visible: false,
            input_buffer: String::new(),
        };
        ac.load_builtin_hints();
        ac
    }

    fn load_builtin_hints(&mut self) {
        let hints: &[(&str, &str)] = &[
            ("ls", "列出目录内容"),
            ("cd", "切换目录"),
            ("pwd", "显示当前目录"),
            ("cat", "查看文件内容"),
            ("grep", "搜索文本模式"),
            ("find", "查找文件"),
            ("mkdir", "创建目录"),
            ("rm", "删除文件"),
            ("cp", "复制文件"),
            ("mv", "移动/重命名文件"),
            ("chmod", "修改文件权限"),
            ("chown", "修改文件所有者"),
            ("tar", "压缩/解压归档"),
            ("ssh", "SSH 远程连接"),
            ("scp", "SSH 文件传输"),
            ("rsync", "增量文件同步"),
            ("curl", "HTTP 请求工具"),
            ("wget", "下载文件"),
            ("git", "版本控制"),
            ("docker", "容器管理"),
            ("kubectl", "Kubernetes CLI"),
            ("brew", "macOS 包管理"),
            ("npm", "Node.js 包管理"),
            ("cargo", "Rust 包管理/构建"),
            ("python3", "Python 3 解释器"),
            ("node", "Node.js 运行时"),
            ("make", "构建工具"),
            ("vim", "终端文本编辑器"),
            ("nano", "简易文本编辑器"),
            ("top", "进程监控"),
            ("htop", "交互式进程监控"),
            ("ps", "显示进程列表"),
            ("kill", "终止进程"),
            ("ping", "网络连通测试"),
            ("traceroute", "网络路径追踪"),
            ("netstat", "网络连接状态"),
            ("lsof", "列出打开的文件"),
            ("df", "磁盘空间使用"),
            ("du", "目录空间占用"),
            ("head", "查看文件开头"),
            ("tail", "查看文件末尾"),
            ("wc", "统计行/词/字节"),
            ("sort", "排序"),
            ("uniq", "去重"),
            ("awk", "文本处理"),
            ("sed", "流编辑器"),
            ("xargs", "构建命令参数"),
            ("env", "显示/设置环境变量"),
            ("export", "导出环境变量"),
            ("alias", "设置命令别名"),
            ("history", "命令历史"),
            ("man", "查看手册"),
            ("which", "查找命令位置"),
            ("whoami", "当前用户名"),
            ("date", "日期时间"),
            ("echo", "输出文本"),
            ("printf", "格式化输出"),
            ("tee", "同时输出到文件和终端"),
            ("diff", "文件差异对比"),
            ("patch", "应用补丁"),
            ("base64", "Base64 编解码"),
            ("openssl", "加密/证书工具"),
            ("jq", "JSON 处理"),
            ("yq", "YAML 处理"),
            ("ffmpeg", "音视频处理"),
            ("rift", "你正在使用的终端!"),
        ];
        for &(cmd, desc) in hints {
            self.command_hints.insert(cmd, desc);
        }
    }

    pub fn update(&mut self, input: &str) {
        self.update_in(input, None);
    }

    /// Update suggestions for `input` using `cwd` (the active pane's working
    /// directory) when completing relative file/directory paths.
    pub fn update_in(&mut self, input: &str, cwd: Option<&Path>) {
        self.input_buffer = input.to_string();
        self.suggestions.clear();
        self.selected = 0;

        // Check trailing whitespace BEFORE trimming so `"cd "` / `"ls "` enters path completion.
        let trailing_space = input.ends_with(' ') || input.ends_with('\t');
        let trimmed = input.trim();
        if trimmed.is_empty() {
            self.visible = false;
            return;
        }

        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        let is_first_word = parts.len() <= 1 && !trailing_space;

        if is_first_word {
            let prefix = parts.first().copied().unwrap_or("");
            let prefix_lower = prefix.to_lowercase();
            let mut seen_cmds = HashSet::new();

            // `try_read` never blocks the UI thread if the one-time index is still populating.
            if let Ok(idx) = self.index.try_read() {
                for raw_cmd in &idx.path_commands {
                    let cmd = sanitize_candidate(raw_cmd);
                    let cmd = cmd.trim();
                    if cmd.is_empty() {
                        continue;
                    }
                    if cmd.to_lowercase().starts_with(&prefix_lower)
                        && cmd != prefix
                        && seen_cmds.insert(cmd.to_string())
                    {
                        let desc = self
                            .command_hints
                            .get(cmd)
                            .map(|d| sanitize_candidate(d))
                            .unwrap_or_default();
                        self.suggestions.push(Suggestion {
                            text: cmd.to_string(),
                            kind: SuggestionKind::Command,
                            description: desc,
                        });
                    }
                    if self.suggestions.len() >= 8 {
                        break;
                    }
                }

                let mut seen_hist = HashSet::new();
                for raw_cmd in &idx.history {
                    let cmd = sanitize_candidate(raw_cmd);
                    let cmd = cmd.trim();
                    if cmd.is_empty() {
                        continue;
                    }
                    if cmd.to_lowercase().starts_with(&prefix_lower)
                        && cmd != prefix
                        && seen_hist.insert(cmd.to_string())
                    {
                        self.suggestions.push(Suggestion {
                            text: cmd.to_string(),
                            kind: SuggestionKind::History,
                            description: "history".to_string(),
                        });
                    }
                    if self.suggestions.len() >= 12 {
                        break;
                    }
                }
            }
        } else {
            let last_word = if trailing_space {
                ""
            } else {
                parts.last().copied().unwrap_or("")
            };
            if let Some(suggestions) = self.complete_path(last_word, cwd) {
                for mut s in suggestions {
                    s.text = sanitize_candidate(&s.text);
                    s.description = sanitize_candidate(&s.description);
                    if !s.text.trim().is_empty() {
                        self.suggestions.push(s);
                    }
                }
            }
        }

        self.visible = !self.suggestions.is_empty();
    }

    fn complete_path(&self, partial: &str, cwd: Option<&Path>) -> Option<Vec<Suggestion>> {
        if partial == "~" {
            return Some(vec![Suggestion {
                text: "~/".into(),
                kind: SuggestionKind::Directory,
                description: "dir".into(),
            }]);
        }

        let base_cwd = cwd.map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        let (dir, prefix, display_base) = if let Some(rest) = partial.strip_prefix("~/") {
            let home = dirs::home_dir()?;
            if let Some(last_slash) = rest.rfind('/') {
                let sub = &rest[..last_slash];
                let dir = if sub.is_empty() { home } else { home.join(sub) };
                (dir, rest[last_slash + 1..].to_string(), format!("~/{}/", sub))
            } else {
                (home, rest.to_string(), "~/".to_string())
            }
        } else if let Some(last_slash) = partial.rfind('/') {
            let raw_dir = if last_slash == 0 { "/" } else { &partial[..last_slash] };
            let dir = if raw_dir.starts_with('/') {
                PathBuf::from(raw_dir)
            } else {
                base_cwd.join(raw_dir)
            };
            (dir, partial[last_slash + 1..].to_string(), partial[..=last_slash].to_string())
        } else {
            (base_cwd, partial.to_string(), String::new())
        };

        let entries = std::fs::read_dir(&dir).ok()?;
        let mut results = Vec::new();
        let prefix_lower = prefix.to_lowercase();
        let show_hidden = prefix.starts_with('.');

        for entry in entries.flatten() {
            if let Ok(name) = entry.file_name().into_string() {
                if !show_hidden && name.starts_with('.') {
                    continue;
                }
                if name.to_lowercase().starts_with(&prefix_lower) {
                    let is_dir = entry
                        .file_type()
                        .is_ok_and(|t| t.is_dir() || (t.is_symlink() && entry.path().is_dir()));
                    let display = format!("{}{}{}", display_base, name, if is_dir { "/" } else { "" });
                    results.push(Suggestion {
                        text: display,
                        kind: if is_dir { SuggestionKind::Directory } else { SuggestionKind::File },
                        description: if is_dir { "dir".into() } else { "file".into() },
                    });
                }
                if results.len() >= 64 {
                    break;
                }
            }
        }
        results.sort_by(|a, b| a.text.cmp(&b.text));
        results.truncate(8);
        Some(results)
    }

    pub fn select_next(&mut self) {
        if !self.suggestions.is_empty() {
            self.selected = (self.selected + 1) % self.suggestions.len();
        }
    }

    pub fn select_prev(&mut self) {
        if !self.suggestions.is_empty() {
            self.selected = self.selected.checked_sub(1)
                .unwrap_or(self.suggestions.len() - 1);
        }
    }

    pub fn accept(&mut self) -> Option<String> {
        if self.visible && self.selected < self.suggestions.len() {
            let text = self.suggestions[self.selected].text.clone();
            self.visible = false;
            Some(text)
        } else {
            None
        }
    }

    pub fn dismiss(&mut self) {
        self.visible = false;
    }

    pub fn suggestions(&self) -> &[Suggestion] {
        &self.suggestions
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        buffer: &mut [u32],
        buf_width: usize,
        buf_height: usize,
        font: &mut crate::renderer::font::FontManager,
        theme: &crate::config::Theme,
        cursor_x: usize,
        cursor_y: usize,
    ) {
        use crate::ui::kit::{scroll_into_view, Ctx, ListItem, Rect, Tokens, Tone};
        if !self.visible || self.suggestions.is_empty() { return; }
        let tk = Tokens::new(theme, font.cell_width, font.cell_height);
        let mut cx = Ctx::new(buffer, buf_width, buf_height, font, &tk);

        let max_items = 8.min(self.suggestions.len());
        let popup_h = max_items * tk.row_h + 2 * tk.sp.sm;

        // Width: widest "icon text   description" among the visible window.
        let scroll = scroll_into_view(self.selected, 0, max_items);
        let window = &self.suggestions[scroll..(scroll + max_items).min(self.suggestions.len())];
        let want_cols = window.iter().map(suggestion_cols).max().unwrap_or(20);
        let popup_w = (want_cols * tk.cw + 4 * tk.sp.md + 2 * tk.sp.sm)
            .clamp(24 * tk.cw, (buf_width / 2).max(24 * tk.cw))
            .min(buf_width);

        let px = cursor_x.min(buf_width.saturating_sub(popup_w));
        let py = if cursor_y + tk.ch + popup_h + tk.sp.sm < buf_height {
            cursor_y + tk.ch + tk.sp.xs
        } else {
            cursor_y.saturating_sub(popup_h + tk.sp.xs)
        };

        let inner = cx.float(Rect::new(px, py, popup_w, popup_h));
        let labels: Vec<String> = window.iter().map(|s| {
            let icon = match s.kind {
                SuggestionKind::Command => '>',
                SuggestionKind::File => '-',
                SuggestionKind::Directory => '/',
                SuggestionKind::History => '*',
            };
            format!("{} {}", icon, s.text)
        }).collect();
        let items: Vec<ListItem> = window.iter().zip(&labels).map(|(s, l)| {
            let it = ListItem::new(l).meta(&s.description);
            match s.kind {
                SuggestionKind::Directory => it.tone(Tone::Accent),
                SuggestionKind::History => it.dim(),
                _ => it,
            }
        }).collect();
        cx.list(inner, &items, Some(self.selected - scroll), 0, None);
    }
}

pub(crate) fn suggestion_cols(s: &Suggestion) -> usize {
    use crate::ai::chat::markdown::str_cells;
    2 + str_cells(&s.text)
        + if s.description.is_empty() {
            0
        } else {
            3 + str_cells(&s.description)
        }
}

/// Strip ANSI escape sequences and control characters (`\r`, `\n`, `\x1b`,
/// C0/DEL/C1) so autocomplete candidates can never inject newlines or escape
/// sequences into the terminal when accepted.
pub(crate) fn sanitize_candidate(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\x1b' => match it.peek().copied() {
                Some('[') => {
                    it.next();
                    for n in it.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '_' | '^' | 'X') => {
                    it.next();
                    while let Some(n) = it.next() {
                        if n == '\x07' {
                            break;
                        }
                        if n == '\x1b' {
                            if it.peek() == Some(&'\\') {
                                it.next();
                            }
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn scan_path_entries() -> Vec<String> {
    let mut path_commands = Vec::new();
    if let Ok(path_var) = std::env::var("PATH") {
        let mut seen = HashSet::new();
        for dir in path_var.split(':') {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    if let Ok(name) = entry.file_name().into_string() {
                        if seen.insert(name.clone()) {
                            path_commands.push(name);
                        }
                    }
                }
            }
        }
        path_commands.sort();
    }
    path_commands
}

/// Decode zsh metafied bytes (`0x83` followed by `byte ^ 0x20`).
fn unmetafy_zsh(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x83 && i + 1 < bytes.len() {
            out.push(bytes[i + 1] ^ 0x20);
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// Strip ONLY a leading zsh extended-history prefix (`: <ts>:<dur>;`), leaving
/// any semicolons inside compound commands intact.
fn strip_zsh_history_prefix(line: &str) -> &str {
    if let Some(rest) = line.strip_prefix(": ") {
        if let Some((meta, cmd)) = rest.split_once(';') {
            if let Some((ts, dur)) = meta.split_once(':') {
                if !ts.is_empty()
                    && ts.bytes().all(|b| b.is_ascii_digit())
                    && !dur.is_empty()
                    && dur.bytes().all(|b| b.is_ascii_digit())
                {
                    return cmd;
                }
            }
        }
    }
    line
}

fn parse_history_bytes(bytes: &[u8], is_zsh: bool) -> Vec<String> {
    let mut history = Vec::new();
    for raw_line in bytes.split(|&b| b == b'\n').rev().take(500) {
        let line_owned = if is_zsh {
            let unm = unmetafy_zsh(raw_line);
            String::from_utf8_lossy(&unm).into_owned()
        } else {
            String::from_utf8_lossy(raw_line).into_owned()
        };
        let cmd = strip_zsh_history_prefix(line_owned.trim_end_matches('\r')).trim();
        if cmd.len() > 1 {
            history.push(cmd.to_string());
        }
    }
    history
}

fn load_history_entries() -> Vec<String> {
    let history_paths = [
        (dirs::home_dir().map(|h| h.join(".zsh_history")), true),
        (dirs::home_dir().map(|h| h.join(".bash_history")), false),
    ];
    for (path, is_zsh) in history_paths {
        if let Some(path) = path {
            if let Ok(bytes) = std::fs::read(&path) {
                return parse_history_bytes(&bytes, is_zsh);
            }
        }
    }
    Vec::new()
}

#[cfg(test)]
mod qa_tests {
    use super::*;
    use crate::ui::kit::gallery::qa::each_theme;

    #[test]
    fn renders_popup() {
        let mut a = Autocomplete::new();
        a.visible = true;
        let mk = |t: &str, k: SuggestionKind, d: &str| Suggestion { text: t.into(), kind: k, description: d.into() };
        a.suggestions = vec![
            mk("git status", SuggestionKind::History, ""),
            mk("grep", SuggestionKind::Command, "search text patterns"),
            mk("src/", SuggestionKind::Directory, ""),
            mk("Cargo.toml", SuggestionKind::File, "1.2K"),
        ];
        a.selected = 1;
        each_theme("autocomplete", |b, w, h, f, t| a.render(b, w, h, f, t, 200, 300));
    }

    #[test]
    fn trailing_space_triggers_path_completion_in_active_cwd() {
        let dir = std::env::temp_dir().join(format!("rift-ac-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("alpha_dir")).unwrap();
        std::fs::write(dir.join("beta.txt"), "hi").unwrap();

        let mut ac = Autocomplete::with_index(vec!["cd".into(), "cargo".into()], Vec::new());
        // Trailing space after first word must list entries in active `cwd`, NOT search for "cd".
        ac.update_in("cd ", Some(&dir));
        assert!(ac.visible, "suggestions should appear after trailing space");
        let texts: Vec<&str> = ac.suggestions().iter().map(|s| s.text.as_str()).collect();
        assert!(texts.contains(&"alpha_dir/"), "{texts:?}");
        assert!(texts.contains(&"beta.txt"), "{texts:?}");

        // Prefix completion relative to `cwd`.
        ac.update_in("cat be", Some(&dir));
        assert_eq!(ac.suggestions().iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), vec!["beta.txt"]);

        // Tilde completion expands `~`.
        ac.update_in("cd ~", Some(&dir));
        assert_eq!(ac.suggestions().iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), vec!["~/"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zsh_history_unmetafies_and_preserves_compound_semicolons() {
        // UTF-8 for "的" is [0xE7, 0x9A, 0x84]; zsh metafies 0x9A -> 0x83 0xBA and 0x84 -> 0x83 0xA4.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b": 1700000001:0;echo a; echo b\n");
        bytes.extend_from_slice(b": 1700000002:5;ls ");
        bytes.extend_from_slice(&[0xE7, 0x83, 0xBA, 0x83, 0xA4]);
        bytes.push(b'\n');
        bytes.extend_from_slice(b"git status; git diff\n");

        let parsed = parse_history_bytes(&bytes, true);
        assert_eq!(parsed, vec!["git status; git diff", "ls 的", "echo a; echo b"]);
    }

    #[test]
    fn suggestion_cols_uses_cjk_display_width_and_update_in_strips_control_chars() {
        // 6 CJK chars = 12 terminal cells (2 + 2 + 3 + 12 = 19, vs 13 if counted by chars).
        let cjk = Suggestion {
            text: "ls".into(),
            kind: SuggestionKind::Command,
            description: "列出目录内容".into(),
        };
        assert_eq!(suggestion_cols(&cjk), 19);

        // Control characters (`\r`, `\n`, `\x1b` CSI/OSC) must never survive in candidates.
        let mut ac = Autocomplete::with_index(
            vec![
                "git-clean\r".into(),
                "git\x1b[201~evil".into(),
                "\r\n\x1b[31m".into(),
            ],
            vec![
                "git status\r\n".into(),
                "git log\x1b]52;c;ZXY=\x07".into(),
            ],
        );
        ac.update_in("gi", None);
        assert!(ac.visible);
        for s in ac.suggestions() {
            assert!(
                !s.text.chars().any(|c| c.is_control()),
                "control char leaked in candidate: {:?}",
                s.text
            );
            assert!(!s.text.contains("[201~"), "CSI payload leaked: {:?}", s.text);
        }
        let texts: Vec<&str> = ac.suggestions().iter().map(|s| s.text.as_str()).collect();
        assert!(texts.contains(&"git-clean"), "{texts:?}");
        assert!(texts.contains(&"gitevil"), "{texts:?}");
        assert!(texts.contains(&"git status"), "{texts:?}");
        assert!(texts.contains(&"git log"), "{texts:?}");
    }
}
