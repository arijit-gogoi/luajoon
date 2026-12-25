use pulldown_cmark::{html, Event, Options, Parser, Tag};

/// A text as a page can show it.
pub struct Rendered {
    pub html: String,
    pub words: u32,
}

pub struct TooLong {
    pub limit: u32,
}

/// The longest text, in bytes.
const LIMIT: u32 = 200_000;

/// Whether a link can't run a script when someone clicks on it.
fn harmless(url: &str) -> bool {
    let start = url.split(['/', '?', '#']).next().unwrap_or("");
    !start.contains(':') || ["http:", "https:", "mailto:"].iter().any(|s| start.to_ascii_lowercase().starts_with(s))
}

/// Turns Markdown into HTML that is safe to show, whoever wrote it.
pub fn render(text: &str) -> Result<Rendered, TooLong> {
    if text.len() > LIMIT as usize {
        return Err(TooLong { limit: LIMIT });
    }
    let events = Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH);
    let safe = events.map(|event| match event {
        // HTML in the text is shown, and not used.
        Event::Html(t) | Event::InlineHtml(t) => Event::Text(t),
        Event::Start(Tag::Link { link_type, dest_url, title, id }) if !harmless(&dest_url) => {
            drop(dest_url);
            Event::Start(Tag::Link { link_type, dest_url: "#".into(), title, id })
        }
        Event::Start(Tag::Image { link_type, dest_url, title, id }) if !harmless(&dest_url) => {
            drop(dest_url);
            Event::Start(Tag::Image { link_type, dest_url: "#".into(), title, id })
        }
        other => other,
    });
    let mut html = String::with_capacity(text.len() * 2);
    html::push_html(&mut html, safe);
    Ok(Rendered { html, words: text.split_whitespace().count() as u32 })
}

#[cfg(test)]
mod tests {
    use super::render;

    #[test]
    fn runs_nothing_from_the_text() {
        let html = |t: &str| render(t).map(|r| r.html).unwrap_or_default();
        assert_eq!(html("a *b*"), "<p>a <em>b</em></p>\n");
        assert!(!html("<script>x</script>").contains("<script"));
        for url in ["javascript:x", "JaVaScRiPt:x", "data:text/html,x", "java&#115;cript:x"] {
            let shown = html(&format!("[a]({url}) ![b]({url})"));
            assert_eq!(shown, "<p><a href=\"#\">a</a> <img src=\"#\" alt=\"b\" /></p>\n");
        }
        assert!(html("[a](https://example.com/x:y) [b](/c:d)").contains("href=\"/c:d\""));
    }
}
