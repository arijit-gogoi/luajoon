//! The mails that a program sends in `luajoon dev` while no address says where they go. They stay
//! when the program changes, and `/_luajoon/mail` shows them.

use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::{Mutex, MutexGuard};

use mlua::Table;

use crate::dev::OWN;

/// How many stay.
const KEPT: usize = 100;

#[derive(Default)]
pub struct Mails(Mutex<Kept>);

#[derive(Default)]
struct Kept {
    /// The number of the latest one.
    last: u64,
    mails: VecDeque<Mail>,
}

struct Mail {
    number: u64,
    subject: String,
    to: String,
    /// The other lines above it, with their names.
    lines: Vec<(String, String)>,
    /// When it was sent, as people read it.
    time: String,
    text: String,
    html: String,
}

/// What a path under `/_luajoon/mail` gives.
pub enum Answer {
    Page(String),
    /// The HTML of a mail, which may do little; see `POLICY`.
    Mail(String),
    /// The number of the latest mail.
    Latest(String),
}

/// Nothing in a mail runs, as in a mail program. Its links open in place of the page around it.
pub const POLICY: &str = "sandbox allow-popups allow-popups-to-escape-sandbox \
                          allow-top-navigation-by-user-activation; script-src 'none'";

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

const STYLE: &str = "
  :root { color-scheme: dark light; --line: light-dark(#ddd, #333a46); --soft: light-dark(#666, #a7adba);
    --chosen: light-dark(#e8eefc, #232a38); font: 15px/1.5 system-ui, sans-serif; }
  * { box-sizing: border-box; }
  body { margin: 0; height: 100vh; display: grid; grid-template-columns: 20rem 1fr;
    background: light-dark(#fff, #111318); color: light-dark(#111, #eceff4); }
  nav { border-right: 1px solid var(--line); overflow: auto; }
  h1 { font-size: 1rem; margin: 0; padding: 1rem; }
  nav a { display: block; padding: .6rem 1rem; color: inherit; text-decoration: none; border-top: 1px solid var(--line); }
  nav a[aria-current], nav a:hover { background: var(--chosen); }
  nav b, nav span { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  nav span, dt, .none { color: var(--soft); }
  main { display: flex; flex-direction: column; min-width: 0; min-height: 0; padding: 1rem; gap: 1rem; }
  h2 { font-size: 1.25rem; margin: 0; overflow-wrap: anywhere; }
  dl { display: grid; grid-template-columns: max-content 1fr; gap: 0 1rem; margin: 0; }
  dd { margin: 0; overflow-wrap: anywhere; }
  iframe { flex: 1; min-height: 20rem; width: 100%; border: 1px solid var(--line); border-radius: 8px; background: #fff; }
  details { flex: none; }
  summary { cursor: pointer; }
  pre { white-space: pre-wrap; overflow-wrap: anywhere; max-height: 40vh; overflow: auto; }
  .none { margin: auto; }
  @media (max-width: 45rem) { body { grid-template-columns: 1fr; height: auto; }
    nav { border-right: 0; border-bottom: 1px solid var(--line); max-height: 40vh; } iframe { min-height: 70vh; } }
";

impl Mails {
    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keep what `mail.lua` gives, and say which number it has.
    pub fn add(&self, mail: &Table) -> mlua::Result<u64> {
        let text = |name: &str| Ok::<_, mlua::Error>(mail.get::<Option<String>>(name)?.unwrap_or_default());
        let list = |name: &str| Ok::<_, mlua::Error>(mail.get::<Vec<String>>(name)?.join(", "));
        let mut lines = vec![
            ("From".to_string(), text("from")?),
            ("To".to_string(), text("to")?),
            ("Cc".to_string(), list("cc")?),
            ("Bcc".to_string(), list("bcc")?),
            ("Reply-To".to_string(), text("replyTo")?),
        ];
        let headers = mail.get::<Table>("headers")?.pairs().collect::<mlua::Result<Vec<(String, String)>>>()?;
        let mut headers: Vec<_> = headers.into_iter().collect();
        headers.sort();
        lines.extend(headers);
        lines.retain(|(_, value)| !value.is_empty());
        let mut kept = self.kept();
        let mail = Mail {
            number: kept.last + 1,
            subject: text("subject")?,
            to: text("to")?,
            lines,
            time: text("time")?,
            text: text("text")?,
            html: text("html")?,
        };
        kept.last = mail.number;
        kept.mails.push_front(mail);
        kept.mails.truncate(KEPT);
        Ok(kept.last)
    }

    /// Answer for what comes after `/_luajoon/mail`, if there is something.
    pub fn answer(&self, path: &str) -> Option<Answer> {
        let kept = self.kept();
        if matches!(path, "" | "/") {
            return Some(Answer::Page(page(&kept, kept.mails.front())));
        }
        let path = path.strip_prefix('/')?;
        if path == "latest" {
            return Some(Answer::Latest(kept.last.to_string()));
        }
        let (number, rest) = path.split_once('/').unwrap_or((path, ""));
        let mail = kept.mails.iter().find(|m| m.number.to_string() == number)?;
        match rest {
            "" => Some(Answer::Page(page(&kept, Some(mail)))),
            "html" => Some(Answer::Mail(with_target(&mail.html))),
            _ => None,
        }
    }
}

/// Let links leave the frame.
fn with_target(html: &str) -> String {
    let doctype = html.get(..9).is_some_and(|start| start.eq_ignore_ascii_case("<!doctype"));
    let at = html.find('>').filter(|_| doctype).map_or(0, |at| at + 1);
    format!("{}<base target=\"_top\">{}", &html[..at], &html[at..])
}

fn page(kept: &Kept, chosen: Option<&Mail>) -> String {
    let title = chosen.map_or("Mail".to_string(), |m| escape(&m.subject));
    let mut out = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\"><title>{title}</title><style>{STYLE}</style></head>\
         <body><nav><h1>Mail that the program sent</h1>"
    );
    for m in &kept.mails {
        let current = if chosen.is_some_and(|c| c.number == m.number) { " aria-current=\"page\"" } else { "" };
        let (subject, to) = (escape(&m.subject), escape(&m.to));
        let _ = write!(
            out,
            "<a href=\"{OWN}mail/{}\"{current}><b>{subject}</b><span>{to}</span><span>{}</span></a>",
            m.number,
            escape(&m.time)
        );
    }
    out += "</nav><main>";
    if let Some(m) = chosen {
        let _ = write!(out, "<h2>{title}</h2><dl>");
        for (name, value) in &m.lines {
            let _ = write!(out, "<dt>{}</dt><dd>{}</dd>", escape(name), escape(value));
        }
        let _ = write!(
            out,
            "</dl><iframe src=\"{OWN}mail/{}/html\" title=\"The mail\"></iframe>\
             <details><summary>As text, for mail programs without HTML</summary><pre>\n{}</pre></details>",
            m.number,
            escape(&m.text)
        );
    } else {
        out += "<p class=\"none\">Nothing yet. A mail shows up here as soon as the program sends it.</p>";
    }
    let _ = write!(
        out,
        "</main><script>
  setInterval(async () => {{
    if (document.hidden) return;
    const answer = await fetch(\"{OWN}mail/latest\").catch(() => null);
    if (answer && answer.ok && (await answer.text()) !== \"{}\") location.reload();
  }}, 1000);
</script></body></html>",
        kept.last
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lets_links_leave_the_frame() {
        assert_eq!(with_target("<!DOCTYPE html><p>é"), "<!DOCTYPE html><base target=\"_top\"><p>é");
        assert_eq!(with_target("<p>é</p>"), "<base target=\"_top\"><p>é</p>");
        assert_eq!(with_target("éééééé"), "<base target=\"_top\">éééééé");
    }
}
