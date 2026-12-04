//! Terminal output cleaning and `OSC 9;4` progress parsing.
//!
//! Local bash runs through a half-PTY so progress-reporting tools emit
//! `OSC 9;4` sequences and rich terminal output for the UI, while everything
//! the model sees passes through [`TermCleaner`] to strip ANSI/VT escapes and
//! collapse `\r` overwrites into plain lines.

use serde::{Deserialize, Serialize};

use crate::Structured;

const MAX_ESC_BYTES: usize = 4 * 1024;
const MAX_LINE_BYTES: usize = 64 * 1024;

/// ConEmu / WezTerm / Ghostty `OSC 9;4` progress bar state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TermProgressState {
    None,
    Normal,
    Error,
    Indeterminate,
    Warning,
}

/// Payload of the `term.progress` marker (v1) pushed via `Progress::Data`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct TermProgress {
    pub state: TermProgressState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub percent: Option<u8>,
}

impl Structured for TermProgress {
    const TAG: &'static str = "term.progress";
    const V: u32 = 1;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum EscState {
    #[default]
    Ground,
    Esc,
    EscCharset,
    Csi,
    Osc,
    OscEsc,
}

/// Streaming cleaner for terminal output. Strips VT/ANSI escape sequences,
/// collapses `\r` line overwrites and `\x08` backspaces, and extracts
/// `OSC 9;4` progress events.
#[derive(Debug, Default)]
pub struct TermCleaner {
    state: EscState,
    esc: String,
    line: String,
    pending_cr: bool,
}

impl TermCleaner {
    /// Clean a complete string in one shot.
    pub fn clean(s: &str) -> String {
        let mut cleaner = Self::default();
        let (mut out, _) = cleaner.push(s);
        out.push_str(&cleaner.finish());
        out
    }

    /// Feed one chunk of raw terminal output. Returns completed clean lines
    /// (each ending in `\n`) and any `OSC 9;4` progress events parsed from it.
    pub fn push(&mut self, chunk: &str) -> (String, Vec<TermProgress>) {
        let mut out = String::new();
        let mut events = Vec::new();
        for ch in chunk.chars() {
            match self.state {
                EscState::Ground => self.step_ground(ch, &mut out),
                EscState::Esc => self.step_esc(ch),
                EscState::EscCharset => {
                    self.state = EscState::Ground;
                }
                EscState::Csi => self.step_csi(ch),
                EscState::Osc => self.step_osc(ch, &mut events),
                EscState::OscEsc => self.step_osc_esc(ch, &mut events),
            }
        }
        (out, events)
    }

    /// The current unfinished line (not yet terminated by `\n`).
    pub fn partial(&self) -> &str {
        &self.line
    }

    /// Flush any remaining partial line at EOF.
    pub fn finish(&mut self) -> String {
        self.pending_cr = false;
        self.state = EscState::Ground;
        self.esc.clear();
        std::mem::take(&mut self.line)
    }

    fn flush_pending_cr(&mut self) {
        if self.pending_cr {
            self.line.clear();
            self.pending_cr = false;
        }
    }

    fn step_ground(&mut self, ch: char, out: &mut String) {
        match ch {
            '\r' => {
                self.flush_pending_cr();
                self.pending_cr = true;
            }
            '\n' => {
                self.pending_cr = false;
                out.push_str(&self.line);
                out.push('\n');
                self.line.clear();
            }
            '\x1b' => {
                self.flush_pending_cr();
                self.state = EscState::Esc;
                self.esc.clear();
            }
            '\x08' => {
                self.flush_pending_cr();
                self.line.pop();
            }
            '\t' => {
                self.flush_pending_cr();
                self.push_char('\t', out);
            }
            c if (c as u32) < 0x20 || c == '\x7f' => {
                self.flush_pending_cr();
            }
            c => {
                self.flush_pending_cr();
                self.push_char(c, out);
            }
        }
    }

    fn push_char(&mut self, ch: char, out: &mut String) {
        self.line.push(ch);
        if self.line.len() > MAX_LINE_BYTES {
            out.push_str(&self.line);
            out.push('\n');
            self.line.clear();
        }
    }

    fn step_esc(&mut self, ch: char) {
        self.esc.clear();
        match ch {
            '[' => self.state = EscState::Csi,
            ']' => self.state = EscState::Osc,
            '(' | ')' | '#' => self.state = EscState::EscCharset,
            _ => self.state = EscState::Ground,
        }
    }

    fn step_csi(&mut self, ch: char) {
        if ('\x40'..='\x7e').contains(&ch) {
            if ch == 'K' {
                self.line.clear();
            }
            self.state = EscState::Ground;
            self.esc.clear();
        } else {
            self.esc.push(ch);
            if self.esc.len() > MAX_ESC_BYTES {
                self.state = EscState::Ground;
                self.esc.clear();
            }
        }
    }

    fn step_osc(&mut self, ch: char, events: &mut Vec<TermProgress>) {
        match ch {
            '\x07' => {
                if let Some(ev) = parse_osc_progress(&self.esc) {
                    events.push(ev);
                }
                self.state = EscState::Ground;
                self.esc.clear();
            }
            '\x1b' => {
                self.state = EscState::OscEsc;
            }
            _ => {
                self.esc.push(ch);
                if self.esc.len() > MAX_ESC_BYTES {
                    self.state = EscState::Ground;
                    self.esc.clear();
                }
            }
        }
    }

    fn step_osc_esc(&mut self, ch: char, events: &mut Vec<TermProgress>) {
        match ch {
            '\\' | '\x07' => {
                if let Some(ev) = parse_osc_progress(&self.esc) {
                    events.push(ev);
                }
                self.state = EscState::Ground;
                self.esc.clear();
            }
            other => {
                self.esc.clear();
                self.step_esc(other);
            }
        }
    }
}

fn parse_osc_progress(body: &str) -> Option<TermProgress> {
    let mut parts = body.split(';');
    if parts.next() != Some("9") || parts.next() != Some("4") {
        return None;
    }
    let state = match parts.next()?.trim() {
        "0" => TermProgressState::None,
        "1" => TermProgressState::Normal,
        "2" => TermProgressState::Error,
        "3" => TermProgressState::Indeterminate,
        "4" => TermProgressState::Warning,
        _ => return None,
    };
    let percent = match parts.next() {
        None => None,
        Some(raw) => {
            let s = raw.trim();
            if s.is_empty() {
                None
            } else if let Ok(n) = s.parse::<i32>() {
                Some(n.clamp(0, 100) as u8)
            } else if let Ok(n) = s.parse::<f64>() {
                if n.is_finite() {
                    Some(n.round().clamp(0.0, 100.0) as u8)
                } else {
                    return None;
                }
            } else {
                return None;
            }
        }
    };
    Some(TermProgress { state, percent })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_sgr_and_keeps_osc8_text() {
        let raw =
            "\x1b[1;31merror\x1b[0m: see \x1b]8;;https://example.com\x07the docs\x1b]8;;\x07\n";
        assert_eq!(TermCleaner::clean(raw), "error: see the docs\n");
    }

    #[test]
    fn parses_osc_9_4_bel_and_st_and_edge_cases() {
        let mut cleaner = TermCleaner::default();
        let raw = concat!(
            "\x1b]9;4;1;42\x07",
            "\x1b]9;4;2;\x1b\\",
            "\x1b]9;4;3\x07",
            "\x1b]9;4;4;150\x1b\\",
            "\x1b]9;4;0;\x07",
            "\x1b]9;4;9;50\x07",
            "\x1b]9;4;1;bogus\x07",
            "ok\n",
        );
        let (out, events) = cleaner.push(raw);
        assert_eq!(out, "ok\n");
        assert_eq!(
            events,
            vec![
                TermProgress {
                    state: TermProgressState::Normal,
                    percent: Some(42),
                },
                TermProgress {
                    state: TermProgressState::Error,
                    percent: None,
                },
                TermProgress {
                    state: TermProgressState::Indeterminate,
                    percent: None,
                },
                TermProgress {
                    state: TermProgressState::Warning,
                    percent: Some(100),
                },
                TermProgress {
                    state: TermProgressState::None,
                    percent: None,
                },
            ]
        );
    }

    #[test]
    fn handles_split_escapes_and_split_crlf() {
        let mut cleaner = TermCleaner::default();
        let (o1, e1) = cleaner.push("hello\x1b[3");
        assert!(o1.is_empty() && e1.is_empty());
        let (o2, e2) = cleaner.push("2m world\r");
        assert!(o2.is_empty() && e2.is_empty());
        let (o3, e3) = cleaner.push("\nline2\x1b]9;4;1;");
        assert_eq!(o3, "hello world\n");
        assert!(e3.is_empty());
        let (o4, e4) = cleaner.push("75\x1b\\!\n");
        assert_eq!(o4, "line2!\n");
        assert_eq!(
            e4,
            vec![TermProgress {
                state: TermProgressState::Normal,
                percent: Some(75),
            }]
        );
        assert_eq!(cleaner.finish(), "");
    }

    #[test]
    fn collapses_cr_overwrites_erase_line_and_backspace() {
        assert_eq!(TermCleaner::clean("10%\r50%\r100%\n"), "100%\n");
        assert_eq!(TermCleaner::clean("keep? \x1b[Kgone\n"), "gone\n");
        assert_eq!(TermCleaner::clean("ab\x08cd\x08\n"), "ac\n");
    }

    #[test]
    fn cleans_real_cargo_capture() {
        let raw = "\x1b]9;4;0;\x1b\\\x1b[1m\x1b[92m   Compiling\x1b[0m osc94 v0.1.0 (/private/tmp/osc94)\n\x1b[1m\x1b[96m    Building\x1b[0m [   ] 0/3: osc94(build.rs)   \x1b]9;4;1;0\x1b\\\r\x1b[1m\x1b[96m    Building\x1b[0m [==>  ] 1/3   \x1b]9;4;1;33\x1b\\\r\x1b[K\x1b]9;4;0;\x1b\\\x1b[1m\x1b[92m    Finished\x1b[0m \x1b]8;;https://x\x1b\\`dev` profile\x1b]8;;\x1b\\ target(s) in 3.66s\n";
        let mut cleaner = TermCleaner::default();
        let (mut out, events) = cleaner.push(raw);
        out.push_str(&cleaner.finish());
        assert_eq!(
            out,
            "   Compiling osc94 v0.1.0 (/private/tmp/osc94)\n    Finished `dev` profile target(s) in 3.66s\n"
        );
        assert_eq!(
            events,
            vec![
                TermProgress {
                    state: TermProgressState::None,
                    percent: None,
                },
                TermProgress {
                    state: TermProgressState::Normal,
                    percent: Some(0),
                },
                TermProgress {
                    state: TermProgressState::Normal,
                    percent: Some(33),
                },
                TermProgress {
                    state: TermProgressState::None,
                    percent: None,
                },
            ]
        );
    }

    #[test]
    fn enforces_escape_and_line_caps() {
        let long_esc = format!("\x1b]{}still-alive\n", "a".repeat(MAX_ESC_BYTES + 16));
        let esc_out = TermCleaner::clean(&long_esc);
        assert!(esc_out.ends_with("still-alive\n"), "{esc_out:?}");
        assert!(esc_out.len() < 64, "{esc_out:?}");

        let long_line = format!("{}Z", "x".repeat(MAX_LINE_BYTES + 1));
        let cleaned = TermCleaner::clean(&long_line);
        assert!(cleaned.contains('\n'));
        assert!(cleaned.ends_with('Z'));
    }
}
