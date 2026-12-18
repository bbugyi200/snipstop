//! Editorial terminal styling for snipstop.
//!
//! Hairline tables use thin rules rather than heavy ASCII boxes. Color is
//! suppressed for `--no-color`, `NO_COLOR`, non-TTY stdout, and `--json`.

use std::io::{self, IsTerminal};

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const CYAN: &str = "\x1b[36m";
const MAGENTA: &str = "\x1b[35m";
const AMBER: &str = "\x1b[38;5;214m";

/// Output styling policy for one CLI invocation.
#[derive(Debug, Clone, Copy)]
pub struct Style {
    pub color: bool,
}

impl Style {
    /// Resolve color from flags, `NO_COLOR`, and whether stdout is a TTY.
    pub fn resolve(no_color_flag: bool, json: bool) -> Self {
        if json || no_color_flag || std::env::var_os("NO_COLOR").is_some() {
            return Self { color: false };
        }
        Self {
            color: io::stdout().is_terminal(),
        }
    }

    fn paint(self, code: &str, text: &str) -> String {
        if !self.color || text.is_empty() {
            text.to_string()
        } else {
            format!("{code}{text}{RESET}")
        }
    }

    pub fn bold(self, text: &str) -> String {
        self.paint(BOLD, text)
    }

    pub fn dim(self, text: &str) -> String {
        self.paint(DIM, text)
    }

    pub fn cyan(self, text: &str) -> String {
        self.paint(CYAN, text)
    }

    pub fn magenta(self, text: &str) -> String {
        self.paint(MAGENTA, text)
    }

    pub fn amber(self, text: &str) -> String {
        self.paint(AMBER, text)
    }

    pub fn green(self, text: &str) -> String {
        self.paint(GREEN, text)
    }

    pub fn red(self, text: &str) -> String {
        self.paint(RED, text)
    }

    /// Highlight tabstops, `#[call]` splices, and `#{var}` tokens.
    pub fn highlight_template(self, input: &str, compact: bool) -> String {
        let text = if compact {
            input.replace('\n', "↵")
        } else {
            input.to_string()
        };
        if !self.color {
            return text;
        }
        let mut out = String::with_capacity(text.len());
        let bytes = text.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'#' && bytes.get(i + 1) == Some(&b'[') {
                if let Some(end) = find_matching(&text, i + 1, b'[', b']') {
                    out.push_str(&self.cyan(&text[i..=end]));
                    i = end + 1;
                    continue;
                }
            }
            if bytes[i] == b'#' && bytes.get(i + 1) == Some(&b'{') {
                if let Some(end) = find_matching(&text, i + 1, b'{', b'}') {
                    out.push_str(&self.magenta(&text[i..=end]));
                    i = end + 1;
                    continue;
                }
            }
            if bytes[i] == b'$' {
                if let Some(end) = tabstop_end(&text, i) {
                    out.push_str(&self.amber(&text[i..end]));
                    i = end;
                    continue;
                }
            }
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    /// Color unified-diff lines (`+` green, `-` red, `@@` cyan).
    pub fn paint_diff(self, diff: &str) -> String {
        let mut out = String::with_capacity(diff.len());
        for (idx, line) in diff.lines().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            let painted = if line.starts_with("+++") || line.starts_with("---") {
                self.dim(line)
            } else if line.starts_with('+') {
                self.green(line)
            } else if line.starts_with('-') {
                self.red(line)
            } else if line.starts_with("@@") {
                self.cyan(line)
            } else {
                line.to_string()
            };
            out.push_str(&painted);
        }
        if diff.ends_with('\n') {
            out.push('\n');
        }
        out
    }

    /// Render a hairline table with a thin header rule.
    pub fn table(self, headers: &[&str], rows: &[Vec<String>]) -> String {
        if headers.is_empty() {
            return String::new();
        }
        let mut widths: Vec<usize> = headers.iter().map(|h| display_width(h)).collect();
        for row in rows {
            for (i, cell) in row.iter().enumerate() {
                if i < widths.len() {
                    widths[i] = widths[i].max(display_width(cell));
                }
            }
        }
        let mut out = String::new();
        for (i, header) in headers.iter().enumerate() {
            if i > 0 {
                out.push_str("  ");
            }
            out.push_str(&pad(header, widths[i]));
        }
        out.push('\n');
        for (i, width) in widths.iter().enumerate() {
            if i > 0 {
                out.push_str("  ");
            }
            out.push_str(&self.dim(&"─".repeat(*width)));
        }
        out.push('\n');
        if rows.is_empty() {
            out.push_str(&self.dim("(none)"));
            out.push('\n');
            return out;
        }
        for row in rows {
            for (i, width) in widths.iter().enumerate() {
                if i > 0 {
                    out.push_str("  ");
                }
                let cell = row.get(i).map(String::as_str).unwrap_or("");
                let padded = pad(cell, *width);
                if i == 0 {
                    out.push_str(&self.bold(&padded));
                } else if i == 1 {
                    out.push_str(&self.dim(&padded));
                } else {
                    out.push_str(&padded);
                }
            }
            out.push('\n');
        }
        out
    }
}

fn pad(text: &str, width: usize) -> String {
    let len = display_width(text);
    if len >= width {
        text.to_string()
    } else {
        format!("{text}{}", " ".repeat(width - len))
    }
}

fn display_width(text: &str) -> usize {
    text.chars().count()
}

fn find_matching(text: &str, open: usize, open_ch: u8, close_ch: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open) != Some(&open_ch) {
        return None;
    }
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        let b = bytes[i];
        if b == open_ch {
            depth += 1;
        } else if b == close_ch {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn tabstop_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'$') {
        return None;
    }
    let mut i = start + 1;
    if bytes.get(i) == Some(&b'{') {
        i += 1;
        let digits = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == digits {
            return None;
        }
        if bytes.get(i) == Some(&b'}') {
            return Some(i + 1);
        }
        if bytes.get(i) == Some(&b':') {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'}' {
                    return Some(i + 1);
                }
                i += 1;
            }
        }
        None
    } else {
        let digits = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        (i > digits).then_some(i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_color_is_a_plain_identity() {
        let style = Style { color: false };
        assert_eq!(style.bold("fe"), "fe");
        assert_eq!(
            style.highlight_template("#[fe] $1 #{project}", true),
            "#[fe] $1 #{project}"
        );
        assert_eq!(style.paint_diff("+ok\n-bad\n"), "+ok\n-bad\n");
    }

    #[test]
    fn compact_rows_use_return_glyphs() {
        let style = Style { color: false };
        assert_eq!(style.highlight_template("a\nb", true), "a↵b");
    }
}
