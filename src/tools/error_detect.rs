use std::time::{Duration, Instant};

use crate::config::Theme;
use crate::renderer::font::FontManager;

/// Cooldown for deduplicating repeated identical errors in [`ErrorDetector::check_line_lazy`].
const DEDUP_COOLDOWN: Duration = Duration::from_secs(2);

pub struct ErrorDetector {
    patterns: Vec<ErrorPattern>,
    last_emitted: Option<(String, Instant)>,
    cooldown: Duration,
}

struct ErrorPattern {
    name: &'static str,
    detector: fn(&str) -> bool,
    context_lines: usize,
}

pub struct DetectedError {
    pub error_type: String,
    pub message: String,
    pub context: Vec<String>,
    pub line_number: usize,
}

impl ErrorDetector {
    pub fn new() -> Self {
        Self {
            patterns: vec![
                ErrorPattern {
                    name: "python_traceback",
                    detector: |line| {
                        line.starts_with("Traceback (most recent call last)")
                            || (line.starts_with("  File \"") && line.contains(", line "))
                    },
                    context_lines: 20,
                },
                ErrorPattern {
                    name: "rust_panic",
                    detector: |line| {
                        (line.contains("thread '") && line.contains("panicked at"))
                            || line.starts_with("stack backtrace:")
                    },
                    context_lines: 15,
                },
                ErrorPattern {
                    name: "node_error",
                    detector: |line| {
                        (line.contains("Error:") && (line.contains("at ") || line.contains("node:")))
                            || line.starts_with("    at ")
                    },
                    context_lines: 15,
                },
                ErrorPattern {
                    name: "command_not_found",
                    detector: |line| {
                        line.contains("command not found") || line.contains("not found: ")
                    },
                    context_lines: 3,
                },
                ErrorPattern {
                    name: "permission_denied",
                    detector: |line| {
                        line.contains("Permission denied") || line.contains("permission denied")
                    },
                    context_lines: 3,
                },
                ErrorPattern {
                    name: "compilation_error",
                    detector: |line| {
                        line.contains("error[E") || (line.contains("error:") && line.contains("-->"))
                    },
                    context_lines: 10,
                },
                ErrorPattern {
                    name: "no_such_file",
                    detector: |line| line.contains("No such file or directory"),
                    context_lines: 3,
                },
                ErrorPattern {
                    name: "connection_refused",
                    detector: |line| {
                        line.contains("Connection refused") || line.contains("connection timed out")
                    },
                    context_lines: 5,
                },
                ErrorPattern {
                    name: "segfault",
                    detector: |line| {
                        line.contains("Segmentation fault") || line.contains("SIGSEGV")
                    },
                    context_lines: 10,
                },
                ErrorPattern {
                    name: "oom",
                    detector: |line| {
                        line.contains("out of memory") || line.contains("Cannot allocate memory")
                    },
                    context_lines: 5,
                },
            ],
            last_emitted: None,
            cooldown: DEDUP_COOLDOWN,
        }
    }

    pub fn matches_any(&self, line: &str) -> bool {
        self.patterns.iter().any(|p| (p.detector)(line))
    }

    fn find_pattern(&self, line: &str) -> Option<&ErrorPattern> {
        self.patterns.iter().find(|p| (p.detector)(line))
    }

    fn slice_context(recent_lines: &[String], line_number: usize, context_lines: usize) -> Vec<String> {
        if recent_lines.is_empty() {
            return Vec::new();
        }
        let start = if line_number < recent_lines.len() {
            line_number.saturating_sub(context_lines)
        } else {
            recent_lines.len().saturating_sub(context_lines)
        };
        recent_lines
            .iter()
            .skip(start)
            .take(context_lines * 2)
            .cloned()
            .collect()
    }

    /// Check `line` and only call `context_fn` if a pattern matches AND this
    /// error is not a duplicate within the throttle cooldown. Avoids allocating
    /// a full terminal grid `Vec<String>` on every non-matching or repeated line.
    #[allow(dead_code)]
    pub fn check_line_lazy(
        &mut self,
        line: &str,
        line_number: usize,
        context_fn: impl FnOnce() -> Vec<String>,
    ) -> Option<DetectedError> {
        let (pattern_name, context_lines) = {
            let p = self.find_pattern(line)?;
            (p.name, p.context_lines)
        };
        let trimmed = line.trim();
        let key = format!("{pattern_name}:{trimmed}");
        let now = Instant::now();
        if let Some((ref prev, at)) = self.last_emitted {
            if prev == &key && now.duration_since(at) < self.cooldown {
                return None;
            }
        }
        let recent = context_fn();
        let context = Self::slice_context(&recent, line_number, context_lines);
        self.last_emitted = Some((key, now));
        Some(DetectedError {
            error_type: pattern_name.to_string(),
            message: trimmed.to_string(),
            context,
            line_number,
        })
    }

    pub fn check_line(
        &self,
        line: &str,
        line_number: usize,
        recent_lines: &[String],
    ) -> Option<DetectedError> {
        let pattern = self.find_pattern(line)?;
        let context = Self::slice_context(recent_lines, line_number, pattern.context_lines);
        Some(DetectedError {
            error_type: pattern.name.to_string(),
            message: line.trim().to_string(),
            context,
            line_number,
        })
    }

    pub fn build_diagnosis_prompt(error: &DetectedError) -> String {
        let context_text = error.context.join("\n");
        format!(
            "Diagnose this terminal error and suggest a fix.\n\
             Error type: {}\n\
             Error message: {}\n\
             Context:\n```\n{}\n```\n\
             Respond with:\n\
             1. What went wrong (one sentence)\n\
             2. How to fix it (specific command or steps)\n\
             3. Prevention tip (if applicable)",
            error.error_type, error.message, context_text
        )
    }
}

pub struct ErrorNotification {
    pub visible: bool,
    pub error: Option<DetectedError>,
    pub diagnosis: Option<String>,
    pub show_until: std::time::Instant,
}

impl ErrorNotification {
    pub fn new() -> Self {
        Self {
            visible: false,
            error: None,
            diagnosis: None,
            show_until: std::time::Instant::now(),
        }
    }

    pub fn show(&mut self, error: DetectedError, duration_secs: u64) {
        self.error = Some(error);
        self.diagnosis = None;
        self.visible = true;
        self.show_until =
            std::time::Instant::now() + std::time::Duration::from_secs(duration_secs);
    }

    pub fn set_diagnosis(&mut self, text: String) {
        self.diagnosis = Some(text);
    }

    pub fn tick(&mut self) {
        if self.visible && std::time::Instant::now() >= self.show_until {
            self.visible = false;
        }
    }

    pub fn dismiss(&mut self) {
        self.visible = false;
    }

    pub fn render(
        &self,
        buffer: &mut [u32],
        width: usize,
        height: usize,
        font: &mut FontManager,
        theme: &Theme,
    ) {
        use crate::ui::kit::{Ctx, Rect, Tokens, Tone};
        if !self.visible {
            return;
        }
        let Some(ref error) = self.error else {
            return;
        };
        let tk = Tokens::new(theme, font.cell_width, font.cell_height);
        let mut cx = Ctx::new(buffer, width, height, font, &tk);

        let diag_lines: Vec<&str> = self.diagnosis.as_deref().map(|d| d.lines().take(3).collect()).unwrap_or_default();
        let body_rows = 2 + diag_lines.len().max(1);
        let w = (46 * tk.cw + 2 * tk.sp.lg).min(width.saturating_sub(2 * tk.sp.lg));
        let h = body_rows * tk.row_h + 2 * tk.sp.sm + 2 * tk.sp.xs;
        let rect = Rect::new(
            width.saturating_sub(w + tk.sp.lg),
            height.saturating_sub(h + tk.sp.lg),
            w,
            h,
        );
        let inner = cx.float(rect);
        // Danger accent bar down the left edge.
        cx.fill_rrect(Rect::new(rect.x + tk.sp.sm, rect.y + tk.sp.sm, 3 * tk.scale, rect.h - 2 * tk.sp.sm), tk.scale + 1, tk.danger);
        let x = inner.x + 3 * tk.scale + tk.sp.sm;
        let avail = inner.right().saturating_sub(x);
        let mut y = inner.y + tk.sp.xs;

        // Error type badge
        cx.badge_line(x, y, &error.error_type, Tone::Danger);
        y += tk.row_h;
        cx.line_fit(x, y, avail, &error.message, tk.text);
        y += tk.row_h;
        if self.diagnosis.is_some() {
            for line in &diag_lines {
                cx.line_fit(x, y, avail, line, tk.success);
                y += tk.row_h;
            }
        } else {
            cx.line_fit(x, y, avail, "analyzing...", tk.text_muted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_line_lazy_skips_context_closure_on_miss_and_duplicate() {
        let mut det = ErrorDetector::new();
        let mut calls = 0usize;

        assert!(det.check_line_lazy("all good", 1, || {
            calls += 1;
            vec!["all good".into()]
        }).is_none());
        assert_eq!(calls, 0);

        let err = det.check_line_lazy("error[E0308]: mismatched types", 500, || {
            calls += 1;
            vec!["line 1".into(), "error[E0308]: mismatched types".into()]
        }).expect("should match rust compilation error");
        assert_eq!(calls, 1);
        assert_eq!(err.error_type, "compilation_error");
        assert_eq!(err.context.len(), 2, "out-of-range line_number falls back to trailing context");

        // Repeated identical error within cooldown does not invoke context_fn.
        assert!(det.check_line_lazy("error[E0308]: mismatched types", 501, || {
            calls += 1;
            vec!["should not run".into()]
        }).is_none());
        assert_eq!(calls, 1);

        // A different error passes immediately.
        assert!(det.check_line_lazy("Segmentation fault (core dumped)", 502, || {
            calls += 1;
            vec!["segfault".into()]
        }).is_some());
        assert_eq!(calls, 2);
    }

    #[test]
    fn show_clears_stale_diagnosis_from_previous_error() {
        let mut notif = ErrorNotification::new();
        notif.show(
            DetectedError {
                error_type: "rust_panic".into(),
                message: "first panic".into(),
                context: Vec::new(),
                line_number: 1,
            },
            10,
        );
        notif.set_diagnosis("old diagnosis".into());
        assert_eq!(notif.diagnosis.as_deref(), Some("old diagnosis"));

        notif.show(
            DetectedError {
                error_type: "oom".into(),
                message: "second error".into(),
                context: Vec::new(),
                line_number: 2,
            },
            10,
        );
        assert!(notif.diagnosis.is_none(), "stale diagnosis must be cleared on new error");
    }
}
