//! Source positions and error messages.

use std::fmt::Write;

/// A range of bytes in one source file, with the line it starts on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub line: u32,
}

impl Span {
    pub fn to(self, end: Span) -> Span {
        Span { end: end.end.max(self.end), ..self }
    }
}

/// An error, with notes that may point at other places in the same file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diag {
    pub span: Span,
    pub msg: String,
    pub notes: Vec<(Option<Span>, String)>,
}

impl Diag {
    pub fn new(span: Span, msg: impl Into<String>) -> Diag {
        Diag { span, msg: msg.into(), notes: Vec::new() }
    }

    pub fn note(mut self, msg: impl Into<String>) -> Diag {
        self.notes.push((None, msg.into()));
        self
    }

    pub fn note_at(mut self, span: Span, msg: impl Into<String>) -> Diag {
        self.notes.push((Some(span), msg.into()));
        self
    }
}

pub struct Source {
    pub path: String,
    pub text: String,
}

impl Source {
    fn excerpt(&self, out: &mut String, span: Span) {
        let start = (span.start as usize).min(self.text.len());
        let begin = self.text[..start].rfind('\n').map_or(0, |i| i + 1);
        let end = self.text[start..].find('\n').map_or(self.text.len(), |i| start + i);
        let line = self.text[begin..end].trim_end_matches('\r');
        // Keep tabs so the marker lines up however wide they are shown.
        let pad: String = self.text[begin..start].chars().map(|c| if c == '\t' { '\t' } else { ' ' }).collect();
        let stop = (span.end as usize).clamp(start, end);
        let width = self.text[start..stop].chars().count().max(1);
        let gutter = span.line.to_string();
        let blank = " ".repeat(gutter.len());
        let _ = writeln!(out, " {gutter} | {line}");
        let _ = writeln!(out, " {blank} | {pad}{}", "^".repeat(width));
    }

    fn column(&self, span: Span) -> usize {
        let start = (span.start as usize).min(self.text.len());
        let begin = self.text[..start].rfind('\n').map_or(0, |i| i + 1);
        self.text[begin..start].chars().count() + 1
    }

    pub fn render(&self, d: &Diag) -> String {
        self.render_as("error", d)
    }

    /// `kind` is "error" or "warning".
    pub fn render_as(&self, kind: &str, d: &Diag) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{}:{}:{}: {kind}: {}", self.path, d.span.line, self.column(d.span), d.msg);
        self.excerpt(&mut out, d.span);
        for (span, msg) in &d.notes {
            match span {
                Some(s) => {
                    let _ = writeln!(out, "{}:{}:{}: note: {}", self.path, s.line, self.column(*s), msg);
                    self.excerpt(&mut out, *s);
                }
                None => {
                    let _ = writeln!(out, "  note: {msg}");
                }
            }
        }
        out
    }
}
