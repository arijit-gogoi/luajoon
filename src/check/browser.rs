//! LuaJoon for the browser in attributes, and the signals it uses. `src/browser.rs` turns it
//! into JavaScript; this checks its types, which are the same as everywhere else.

use super::datastar::{kind_of, written};
use super::{Checker, ModuleInfo, Signal};
use crate::ast::*;
use crate::browser::{self, gives, Compiled, Gives};
use crate::datastar::{ask, By, Declared};
use crate::diag::{Diag, Span};
use crate::html::Field;
use crate::types::*;

/// What Datastar lets a request choose, as far as LuaJoon can say it. The others take a
/// regular expression, or lists of values.
fn options() -> [(&'static str, Ty); 9] {
    let one_of = |all: &[&str]| Ty::Texts(all.iter().map(|s| s.to_string()).collect());
    [
        ("contentType", one_of(&["json", "form"])),
        ("selector", Ty::Str),
        ("openWhenHidden", Ty::Bool),
        ("requestCancellation", one_of(&["auto", "cleanup", "disabled"])),
        ("retry", one_of(&["auto", "error", "always", "never"])),
        ("retryInterval", Ty::Num),
        ("retryScaler", Ty::Num),
        ("retryMaxWait", Ty::Num),
        ("retryMaxCount", Ty::Num),
    ]
}

impl Checker<'_> {
    pub(super) fn declare_signals(&mut self, all: &[SignalDecl]) {
        for d in all {
            if self.signals.contains_key(&d.name.s) {
                self.error(d.name.span, format!("`{}` is already defined", d.name.s));
                continue;
            }
            let want = d.ty.as_ref().map(|t| self.resolve(t));
            let mut ty = match &want {
                Some(want) => {
                    self.expect(&d.start, want);
                    want.clone()
                }
                None => {
                    let whole = self.check(&d.start, Some(&Ty::Int));
                    if whole == Ty::Int {
                        whole
                    } else {
                        self.check(&d.start, None)
                    }
                }
            };
            let start = browser::literal(&d.start);
            if start.is_none() && ty != Ty::Bad {
                let e = Diag::new(d.start.span, "a signal starts as a text, a number, `true` or `false`, written out");
                let name = d.name.s.trim_start_matches('$');
                self.report(e.note(format!(
                    "for a value of the server, set it in the page too: `data-signals:{name}={{value}}`"
                )));
                ty = Ty::Bad;
            }
            if !matches!(ty.plain(), Ty::Bool | Ty::Num | Ty::Int | Ty::Str | Ty::Bad) {
                let msg = format!("a signal is a text, a number or a boolean, not `{}`", self.world.show(&ty));
                let at = d.ty.as_ref().map_or(d.start.span, |t| t.span);
                self.error(at, msg);
                ty = Ty::Bad;
            }
            if let (true, Some(start)) = (ty != Ty::Bad, &start) {
                self.notes.starts.insert(d.name.s.trim_start_matches('$').to_string(), start.clone());
                self.notes.datastar.declared.push(Declared {
                    name: d.name.s.trim_start_matches('$').to_string(),
                    shown: self.world.show(&ty),
                    kind: kind_of(&ty),
                    span: d.name.span,
                });
            }
            self.signals.insert(d.name.s.clone(), Signal { ty, start: start.unwrap_or_default() });
        }
    }

    pub(super) fn offer_signals(&self, all: &[SignalDecl], info: &mut ModuleInfo) {
        for d in all {
            match self.signals.get(&d.name.s) {
                Some(signal) if d.exported => drop(info.signals.insert(d.name.s.clone(), signal.clone())),
                _ => drop(info.private.insert(d.name.s.clone())),
            }
        }
    }

    pub(super) fn import_signal(&mut self, name: &Name, from: &str, info: &ModuleInfo) {
        let signal = info.signals.get(&name.s).cloned().unwrap_or_else(|| {
            let msg = if info.private.contains(&name.s) {
                format!("`{}` isn't exported from `{from}`; add `export` to it there", name.s)
            } else {
                format!("module `{from}` has no `{}`", name.s)
            };
            self.error(name.span, msg);
            Signal { ty: Ty::Bad, start: String::new() }
        });
        if self.signals.insert(name.s.clone(), signal).is_some() {
            self.error(name.span, format!("`{}` is imported twice", name.s));
        }
    }

    /// The type of `$count`.
    pub(super) fn signal(&mut self, at: Span, name: &str) -> Ty {
        let found = self.signals.get(name).map(|s| s.ty.clone());
        if !self.in_browser {
            let d = Diag::new(at, format!("`{name}` is in the visitor's browser, and this runs on the server"));
            self.report(d.note(
                "attributes such as `data-text={$count}` can use it; a form or `signals(req)` sends it to the server",
            ));
            return Ty::Bad;
        }
        found.unwrap_or_else(|| {
            let known: Vec<String> = self.signals.keys().cloned().collect();
            let d = Diag::new(at, format!("there is no signal `{name}` here"));
            self.report(match super::closest(name, &known) {
                Some(near) => d.note(format!("did you mean `{near}`?")),
                None => d.note(format!("declare it above, as in `signal {name} = 0`, or import it")),
            });
            Ty::Bad
        })
    }

    pub(super) fn browser(&mut self, b: &Browser) {
        self.in_browser = true;
        let mistakes = self.diags.len();
        match &b.code {
            Code::Bind(name, field) => self.bind(name, *field),
            Code::Act(all) => {
                let good = self.compiled(browser::act(all));
                for step in all {
                    match step {
                        Step::Set(name, e) => {
                            let want = self.signal(name.span, &name.s);
                            self.expect(e, &want);
                        }
                        Step::Ask(method, address, options) => self.request(method, address, options),
                    }
                }
                self.check_sent(good.filter(|_| self.diags.len() == mistakes));
            }
            Code::Value(e) => match gives(&b.attribute) {
                Some(gives) => {
                    let good = self.compiled(browser::value(e, gives));
                    if good.is_some() {
                        self.browser_value(e, gives);
                    }
                    self.check_sent(good.filter(|_| self.diags.len() == mistakes));
                }
                None => {
                    let d = Diag::new(e.span, format!("`{}` can't use signals in braces yet", b.attribute));
                    self.report(d.note(
                        "`data-text`, `data-show`, `data-class:name`, `data-attr:name`, `data-style:name`, `data-bind` and what acts, such as `data-on:click`, can",
                    ));
                }
            },
        }
        self.in_browser = false;
    }

    /// `post("/votes/{id}", { retry = "never" })`
    fn request(&mut self, method: &Name, address: &Expr, given: &[(Name, Expr)]) {
        let mistakes = self.diags.len();
        self.expect(address, &Ty::Str);
        let mut text = String::new();
        written(address, &mut text);
        if self.diags.len() > mistakes {
            // It is no address at all, or a value in it is wrong.
        } else if text.contains('{') {
            let d = Diag::new(address.span, "these braces would be sent as they are");
            self.report(d.note(format!("a text with values is between backquotes: `{}(`/notes/{{id}}`)`", method.s)));
        } else if !text.starts_with('/') || text.starts_with("//") {
            let d = Diag::new(address.span, "the address of a request starts with a written `/`");
            self.report(
                d.note(format!("write it out here, with values inside, as in `{}(`/notes/{{id}}`)`", method.s)),
            );
        } else if self.muted == 0 {
            self.notes.datastar.asks.extend(ask(By::Browser, Some(&method.s), &text, address.span));
        }
        let known = options();
        for (i, (name, e)) in given.iter().enumerate() {
            if given[..i].iter().any(|(n, _)| n.s == name.s) {
                self.error(name.span, format!("`{}` is given twice", name.s));
            }
            if let Some((_, want)) = known.iter().find(|(n, _)| *n == name.s) {
                self.expect(e, want);
                continue;
            }
            let names: Vec<String> = known.iter().map(|(n, _)| n.to_string()).collect();
            let d = Diag::new(name.span, format!("a request has no option `{}`", name.s));
            self.report(match super::closest(&name.s, &names) {
                Some(near) => d.note(format!("did you mean `{near}`?")),
                None => d.note(format!("there are `{}`", names.join("`, `"))),
            });
        }
    }

    /// Keep the function for the emitter.
    fn compiled<'e>(&mut self, code: Result<Compiled<'e>, Diag>) -> Option<Compiled<'e>> {
        let code = code.map_err(|d| self.report(d)).ok()?;
        self.notes.browser.insert(code.name(), code.entry());
        for name in &code.signals {
            self.starts(name);
        }
        Some(code)
    }

    /// Whoever names a signal also says what it starts as, so that it is there when needed.
    fn starts(&mut self, name: &str) {
        if let Some(signal) = self.signals.get(&format!("${name}")) {
            self.notes.starts.insert(name.to_string(), signal.start.clone());
        }
    }

    /// Whether what the server works out can go to the browser. Its own mistakes are reported.
    fn check_sent(&mut self, code: Option<Compiled>) {
        for e in code.iter().flat_map(|c| &c.given) {
            self.muted += 1;
            let t = self.check(e, None);
            self.muted -= 1;
            if kind_of(&self.apply(&t)).is_none() && !matches!(t.non_nil(), Ty::Bad | Ty::Never | Ty::Nil) {
                let msg =
                    format!("only text, numbers and booleans can go to the browser, not `{}`", self.world.show(&t));
                self.error(e.span, msg);
            }
        }
    }

    fn browser_value(&mut self, e: &Expr, gives: Gives) {
        let l = self.logic(e, None);
        self.state = self.merge_states(l.on_true, l.on_false);
        // As in `{open and "yes"}`, false gives nothing.
        let t = if gives == Gives::Boolean { l.full } else { l.truthy };
        let Some(t) = t else {
            return self.error(e.span, "the two sides have types that can't be combined");
        };
        let t = self.apply(&t);
        if matches!(t, Ty::Bad | Ty::Never) {
            return;
        }
        let simple = matches!(t.plain(), Ty::Str | Ty::Num | Ty::Int);
        let (fits, wanted) = match gives {
            Gives::Text => (simple, "text or a number can go here"),
            Gives::Style => (simple, "text or a number can go in a style"),
            Gives::Attribute => (simple || t == Ty::Bool, "text, a number or a boolean can go here"),
            Gives::Boolean => (t == Ty::Bool, "this is there or not, so it needs a boolean"),
        };
        if fits {
            return;
        }
        let mut d = Diag::new(e.span, format!("{wanted}, found `{}`", self.world.show(&t)));
        if gives == Gives::Boolean && simple {
            d = d.note("compare it with something, as in `$name ~= \"\"` or `$count > 0`");
        } else if t == Ty::Bool {
            d = d.note("to show something only then, write `condition and \"text\"`");
        }
        self.report(d);
    }

    /// What a visitor types has to be of the signal's type, whatever it is.
    fn bind(&mut self, name: &Name, field: Field) {
        let t = self.signal(name.span, &name.s);
        self.starts(name.s.trim_start_matches('$'));
        let wrong = match (&t, field) {
            (Ty::Bad, _) => return,
            (_, Field::File) => "a file isn't text; send it with a form, and read it with `receive` of `luajoon.files`",
            (Ty::Str, _) | (Ty::Bool, Field::Checkbox) | (Ty::Num, Field::Number) => return,
            (Ty::Bool, _) => "a boolean needs `<input type=\"checkbox\">`",
            (Ty::Num, _) => "a number needs `<input type=\"number\">`",
            (Ty::Int, _) => "a visitor can type a fraction; make the signal a `number`",
            _ => "a visitor can type any text; make the signal a `string`",
        };
        self.error(name.span, format!("`{}` is declared as `{}`: {wrong}", name.s, self.world.show(&t)));
    }
}
