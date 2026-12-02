// SPDX-License-Identifier: Apache-2.0
//! What commands print: readable tables and lines by default, JSON with
//! `--json` (or `DEPUTYOS_CE_OUTPUT=json`).
//!
//! Colour goes through `anstream`, which drops it when the output isn't a
//! terminal (or `NO_COLOR` is set) and, on Windows, turns on the console's
//! VT mode or falls back to the older console colour calls.

use std::io::Write;

use anstyle::{AnsiColor, Style};
use serde::Serialize;
use serde_json::Value;

pub const OUTPUT_VAR: &str = "DEPUTYOS_CE_OUTPUT";

pub const BOLD: Style = Style::new().bold();
pub const DIM: Style = Style::new().dimmed();
pub const GOOD: Style = Style::new().fg_color(Some(anstyle::Color::Ansi(AnsiColor::Green)));
pub const WARN: Style = Style::new().fg_color(Some(anstyle::Color::Ansi(AnsiColor::Yellow)));
pub const BAD: Style = Style::new()
    .fg_color(Some(anstyle::Color::Ansi(AnsiColor::Red)))
    .bold();

/// Where and how to print.
#[derive(Debug, Clone, Copy)]
pub struct Output {
    json: bool,
}

impl Output {
    pub fn new(json: bool) -> Self {
        Self { json }
    }

    /// `--json`, or `DEPUTYOS_CE_OUTPUT=json`.
    pub fn from_flag(flag: bool, default_json: bool) -> Self {
        let env = std::env::var(OUTPUT_VAR).ok();
        let json = flag
            || match env.as_deref().map(str::trim) {
                Some("json") => true,
                Some("human") | Some("text") | Some("table") => false,
                _ => default_json,
            };
        Self { json }
    }

    pub fn json(&self) -> bool {
        self.json
    }

    /// As JSON, or as `human` builds it.
    pub fn print_with<T: Serialize + ?Sized>(
        &self,
        value: &T,
        human: impl FnOnce(&T) -> String,
    ) -> anyhow::Result<()> {
        if self.json {
            self.print_json(value)
        } else {
            self.line(human(value).trim_end());
            Ok(())
        }
    }

    /// Pretty JSON, whatever the mode.
    pub fn print_json<T: Serialize + ?Sized>(&self, value: &T) -> anyhow::Result<()> {
        let text = serde_json::to_string_pretty(value)?;
        let mut stdout = std::io::stdout().lock();
        writeln!(stdout, "{text}")?;
        Ok(())
    }

    /// A short "done" for commands that change something: the message in
    /// readable mode, `{"ok": true, …extra}` in JSON.
    pub fn done(&self, message: &str, extra: Value) -> anyhow::Result<()> {
        if self.json {
            let mut body = serde_json::json!({ "ok": true, "message": message });
            if let (Some(body), Value::Object(extra)) = (body.as_object_mut(), extra) {
                body.extend(extra);
            }
            self.print_json(&body)
        } else {
            self.line(&format!("{GOOD}✓{GOOD:#} {message}"));
            Ok(())
        }
    }

    /// One line on stdout (styles stripped where they can't show).
    pub fn line(&self, text: &str) {
        let _ = writeln!(anstream::stdout(), "{text}");
    }

    /// Progress and notes go to stderr so stdout stays clean for scripts.
    pub fn note(&self, text: &str) {
        let _ = writeln!(anstream::stderr(), "{text}");
    }

    /// Print an error: `{"error":{"code","message"}}` on stderr in JSON mode.
    pub fn error(&self, code: &str, message: &str) {
        if self.json {
            let body = serde_json::json!({ "error": { "code": code, "message": message } });
            let _ = writeln!(std::io::stderr(), "{body}");
        } else {
            let _ = writeln!(anstream::stderr(), "{BAD}error:{BAD:#} {message}");
        }
    }
}

/// A table with plain upper-case headings, columns two spaces apart.
pub fn table(headers: &[&str], rows: Vec<Vec<String>>) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let mut table = comfy_table::Table::new();
    table
        .load_preset(comfy_table::presets::NOTHING)
        .set_content_arrangement(comfy_table::ContentArrangement::Disabled)
        .set_header(headers.iter().map(|h| h.to_uppercase()));
    for row in rows {
        table.add_row(row);
    }
    for column in table.column_iter_mut() {
        column.set_padding((0, 2));
    }
    table
        .lines()
        .map(|line| line.trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `key: value` lines, keys padded to line up.
pub fn pairs(rows: &[(&str, String)]) -> String {
    let width = rows
        .iter()
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0);
    rows.iter()
        .map(|(k, v)| format!("{BOLD}{k:<width$}{BOLD:#}  {v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `1.5 GB` for a byte count.
pub fn bytes(n: u64) -> String {
    ce_host::storage::human(n)
}

/// Seconds since 1970 as local `YYYY-MM-DD HH:MM`.
pub fn when(unix: u64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(unix as i64, 0) {
        chrono::LocalResult::Single(t) => t.format("%Y-%m-%d %H:%M").to_string(),
        _ => unix.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_line_up_without_borders() {
        let text = table(
            &["name", "status"],
            vec![
                vec!["alpha".into(), "running".into()],
                vec!["b".into(), "stopped".into()],
            ],
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "NAME   STATUS");
        assert_eq!(lines[1], "alpha  running");
        assert_eq!(lines[2], "b      stopped");
    }
}
