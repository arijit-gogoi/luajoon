//! What `luajoon dev` adds to the server: it changes the program while it runs, and tells the
//! pages in the browser. Each page gets the script `dev.js`, which asks what is new and
//! then loads the page again, or shows why the program doesn't compile.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::desks::Engines;
use crate::{mails, Options, Program};

/// Paths that begin like this don't reach the program.
pub const OWN: &str = "/_luajoon/";
pub const SCRIPT: &str = include_str!("dev.js");
/// How long a page waits for something new before it asks again.
const WAIT: Duration = Duration::from_secs(25);

#[derive(Clone, Default)]
struct State {
    /// Goes up with every change.
    number: u64,
    /// Goes up with every new program. 0 is none.
    program: u64,
    engines: Option<Arc<Engines>>,
    /// Why the newest code doesn't run. An older program may still do.
    problem: Option<Arc<str>>,
    /// Whether the first program, or the next one, is about to come.
    starting: bool,
    closed: bool,
}

/// The program as it is now.
pub struct Dev {
    state: watch::Sender<State>,
    /// Tells the numbers of this server from those of one that ran before.
    since: u128,
    runtime: Handle,
    options: Options,
}

impl Dev {
    pub(crate) fn new(runtime: &Handle, options: Options) -> Dev {
        Dev {
            state: watch::Sender::new(State { starting: true, ..State::default() }),
            since: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis()),
            runtime: runtime.clone(),
            options,
        }
    }

    fn change(&self, how: impl FnOnce(&mut State)) {
        self.state.send_modify(|s| {
            s.number += 1;
            how(s);
        });
    }

    /// Say what is wrong with the newest code, or that nothing is. The program stays.
    pub fn tell(&self, problem: Option<String>) {
        self.change(|s| {
            s.problem = problem.map(Into::into);
            s.starting = false;
        });
    }

    /// Put a program in the place of the one before. Requests wait until it's there. Gives what
    /// is wrong with it, if it can't be loaded.
    pub fn run(&self, program: Program) -> Result<(), String> {
        let mut old = None;
        // Not both at once, since they could do the same background work.
        self.state.send_modify(|s| {
            old = s.engines.take();
            s.starting = true;
        });
        if old.is_some_and(|old| !old.stop()) {
            eprintln!(
                "luajoon: the program from before the change is still busy, maybe with a loop that never ends. \
                 It takes up a processor core until you restart `luajoon dev`"
            );
        }
        match Engines::start(program, &self.runtime, &self.options) {
            Ok(engines) => {
                self.change(|s| {
                    s.engines = Some(engines);
                    s.program += 1;
                    s.problem = None;
                    s.starting = false;
                });
                Ok(())
            }
            Err(problem) => {
                self.tell(Some(problem.clone()));
                Err(problem)
            }
        }
    }

    /// The program for a request, with its name for the script, or else why there is none.
    pub(crate) async fn engines(&self) -> (String, Result<Arc<Engines>, Arc<str>>) {
        let mut state = self.state.subscribe();
        let now = state.wait_for(|s| s.closed || !s.starting).await.map(|s| s.clone()).unwrap_or_default();
        let missing = || now.problem.clone().unwrap_or_else(|| "The server is stopping.".into());
        (self.name(now.program), now.engines.clone().ok_or_else(missing))
    }

    /// What there is for a path after `/_luajoon/mail`.
    pub(crate) fn mail(&self, path: &str) -> Option<mails::Answer> {
        self.options.mails.answer(path)
    }

    fn name(&self, number: u64) -> String {
        format!("{}-{number}", self.since)
    }

    /// What a page wants to know, once it differs from `seen`: the name of this state, that of the
    /// program, and what is wrong, on a line each. The last can have more lines.
    pub(crate) async fn news(&self, seen: &str) -> String {
        let mut state = self.state.subscribe();
        let new = state.wait_for(|s| s.closed || (!s.starting && self.name(s.number) != seen));
        let _ = tokio::time::timeout(WAIT, new).await;
        let now = state.borrow().clone();
        let problem = now.problem.as_deref().unwrap_or_default();
        format!("{}\n{}\n{problem}", self.name(now.number), self.name(now.program))
    }

    /// Let go of all pages that wait, as the server stops.
    pub(crate) fn close(&self) {
        self.change(|s| s.closed = true);
    }

    pub(crate) fn stop(&self) {
        let engines = self.state.borrow().engines.clone();
        if let Some(engines) = engines {
            engines.stop();
        }
    }
}

/// Whether a request is for a page that the browser shows in a tab, going by its headers
/// `Sec-Fetch-Dest` and `Accept`. Browsers leave out the first for an address that is neither
/// HTTPS nor this computer. What scripts ask for doesn't begin with HTML.
pub fn is_page(destination: Option<&str>, accept: Option<&str>) -> bool {
    match destination {
        Some(destination) => destination == "document",
        None => accept.is_some_and(|a| a.starts_with("text/html")),
    }
}

/// The element that loads the script. `sent` is for the answer to a form, which can't be loaded
/// again without sending it again.
fn element(program: &str, sent: bool) -> String {
    let sent = if sent { "&amp;sent" } else { "" };
    format!("<script src=\"{OWN}dev.js?program={program}{sent}\"></script>")
}

/// Add the script to a page.
pub fn add_script(page: &[u8], program: &str, sent: bool) -> Vec<u8> {
    const END: &[u8] = b"</body>";
    let at = page.windows(END.len()).rposition(|w| w.eq_ignore_ascii_case(END)).unwrap_or(page.len());
    [&page[..at], element(program, sent).as_bytes(), &page[at..]].concat()
}

/// Plain text as a page that looks the same, so that it can have the script.
pub fn text_page(text: &[u8], program: &str, sent: bool) -> Vec<u8> {
    let text = String::from_utf8_lossy(text).replace('&', "&amp;").replace('<', "&lt;");
    let page = format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"color-scheme\" content=\"light dark\">\
         <pre style=\"white-space: pre-wrap\">\n{text}</pre>{}",
        element(program, sent)
    );
    page.into_bytes()
}

/// Let a `Content-Security-Policy` allow the script and what it asks for, and nothing else, so that
/// what the page itself may not do still fails here.
pub fn allow_script(policy: &str, host: &str) -> String {
    // Either would end the address.
    if host.contains([';', ',']) {
        return policy.to_string();
    }
    let own = format!("{host}{OWN}");
    // Commas separate whole policies, each of which has to allow it.
    let policies = policy.split(',').map(|policy| {
        let mut rules: Vec<Vec<&str>> = policy
            .split(';')
            .map(|r| r.split_ascii_whitespace().collect())
            .filter(|r: &Vec<_>| !r.is_empty())
            .collect();
        let find = |rules: &[Vec<&str>], name: &str| rules.iter().position(|r| r[0].eq_ignore_ascii_case(name));
        // What each kind falls back to when the policy doesn't name it.
        for names in [&["script-src-elem", "script-src", "default-src"][..], &["connect-src", "default-src"]] {
            let Some(at) = names.iter().find_map(|name| find(&rules, name)) else { continue };
            let mut rule: Vec<&str> = rules[at].iter().copied().filter(|s| !s.eq_ignore_ascii_case("'none'")).collect();
            rule.push(&own);
            if rule[0].eq_ignore_ascii_case("default-src") {
                rule[0] = names[names.len() - 2];
                rules.push(rule);
            } else {
                rules[at] = rule;
            }
        }
        rules.iter().map(|r| r.join(" ")).collect::<Vec<_>>().join("; ")
    });
    policies.collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_pages() {
        assert!(is_page(Some("document"), None));
        assert!(is_page(None, Some("text/html,application/xhtml+xml")));
        assert!(!is_page(Some("empty"), Some("text/html")));
        // Datastar asks like this.
        assert!(!is_page(None, Some("text/event-stream, text/html, application/json")));
        assert!(!is_page(None, None));
    }

    #[test]
    fn adds_the_script() {
        let add = |page: &str| String::from_utf8(add_script(page.as_bytes(), "7-1", false)).expect("text");
        let script = "<script src=\"/_luajoon/dev.js?program=7-1\"></script>";
        assert_eq!(add("<body><p>a</p></BODY></html>"), format!("<body><p>a</p>{script}</BODY></html>"));
        assert_eq!(add("<p>a</p>"), format!("<p>a</p>{script}"));
        let page = String::from_utf8(text_page(b"a < b & c", "7-1", true)).expect("text");
        assert!(page.contains("\na &lt; b &amp; c</pre>") && page.contains("7-1&amp;sent"), "{page}");
    }

    #[test]
    fn lets_policies_allow_the_script() {
        let own = "localhost:80/_luajoon/";
        for (policy, wanted) in [
            (
                "default-src 'none'; style-src 'self'",
                format!("default-src 'none'; style-src 'self'; script-src {own}; connect-src {own}"),
            ),
            (
                "script-src 'self' 'unsafe-eval';connect-src 'none';",
                format!("script-src 'self' 'unsafe-eval' {own}; connect-src {own}"),
            ),
            ("img-src *", "img-src *".to_string()),
            ("script-src a, connect-src b", format!("script-src a {own}, connect-src b {own}")),
        ] {
            assert_eq!(allow_script(policy, "localhost:80"), wanted);
        }
    }
}
