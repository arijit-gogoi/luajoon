//! `cookie theme: Theme = Dark`: a cookie that can only hold what fits its type. `web.typed` in
//! `runtime/luajoon/web.lua` reads and writes it, from what this says about the type.

use super::derive::text_list;
use super::{Checker, TypeDef};
use crate::ast::*;
use crate::diag::Diag;
use crate::emit::lua_string;
use crate::types::*;

const WEB: &str = "luajoon.web";

impl Checker<'_> {
    fn web_record(&self, name: &str) -> Option<u32> {
        match self.modules.get(WEB)?.types.get(name)? {
            TypeDef::Record(id) => Some(*id),
            _ => None,
        }
    }

    /// `Cookie` of `luajoon.web`.
    fn cookie_record(&self) -> Option<u32> {
        self.web_record("Cookie")
    }

    /// Whether this is a `Site` of `luajoon.web`.
    pub(super) fn is_site(&self, t: &Ty) -> bool {
        matches!(self.shallow(t), Ty::Rec(id, _) if Some(id) == self.web_record("Site"))
    }

    pub(super) fn cookie(&mut self, e: &Expr, decl: &CookieDecl) -> Ty {
        let ty = self.resolve(&decl.ty);
        if let Some(start) = &decl.start {
            self.expect(start, &ty);
        }
        if let Some(domain) = &decl.domain {
            let got = self.check(domain, None);
            if got != Ty::Bad && !self.is_site(&got) {
                let msg = format!(
                    "`domain` takes the site whose subdomains share the cookie, found `{}`",
                    self.world.show(&got)
                );
                self.report(Diag::new(domain.span, msg).note(
                    "make one at the top level with `newSite` of `luajoon.web`, as in `local site = newSite(\"https://example.com\")`",
                ));
            }
        }
        let shown = self.world.show(&ty);
        let (kind, ty) = match self.cookie_kind(&ty.non_nil()) {
            Ok(kind) => (kind, ty),
            Err(why) => {
                let msg = format!("a cookie is one short text, and can't hold `{shown}`");
                self.report(Diag::new(decl.ty.span, msg).note(why));
                ("\"unknown\"".to_string(), Ty::Bad)
            }
        };
        match &decl.start {
            Some(_) if matches!(ty, Ty::Opt(_)) => {
                let d = Diag::new(decl.ty.span, "a cookie with a default is never nil, so leave out the `?`");
                self.report(d.note("or leave out the default, to see whether the visitor has the cookie"));
            }
            None if !matches!(ty, Ty::Opt(_) | Ty::Bad) => {
                let d = Diag::new(decl.name.span, "this needs a value for visitors who don't have the cookie yet");
                self.report(d.note(format!("write one after `=`, or `{shown}?` to get nil")));
            }
            _ => {}
        }
        self.notes.cookies.insert(e.id, kind);
        match self.cookie_record() {
            Some(id) if ty != Ty::Bad => Ty::Rec(id, vec![ty]),
            _ => Ty::Bad,
        }
    }

    /// A type as `derive.fromText` reads it, or what to write instead.
    fn cookie_kind(&self, t: &Ty) -> Result<String, String> {
        let one_each = "write a `cookie` for each thing to keep; for more, keep it in a database under a random token";
        match t {
            Ty::Bool | Ty::Num | Ty::Int | Ty::Str | Ty::Texts(_) | Ty::New(..) | Ty::Bad => Ok(self.describe_type(t)),
            Ty::Rec(id, _) if self.is_secret(*id) => {
                Err("the visitor can read a cookie; keep a random token there, and the secret here".into())
            }
            Ty::Rec(id, _) if self.time_kind(t).is_some() || self.world.records[*id as usize].derives("Text") => {
                Ok(self.describe_type(t))
            }
            Ty::Rec(..) | Ty::Union(_) => {
                let all = t.members();
                let Some(tag) = self.world.tag_field(&all) else {
                    return Err(format!("{one_each}; a record that is one text can say so with `derives Text`"));
                };
                if let Some((id, _)) = all.iter().find(|(id, _)| !self.world.records[*id as usize].fields.is_empty()) {
                    let name = &self.world.records[*id as usize].name;
                    return Err(format!("`{name}` has fields, and only cases without any fit into a cookie"));
                }
                let texts = all.iter().map(|(id, _)| self.world.case_text(*id).to_string()).collect();
                Ok(format!("{{ cases = {}, tag = {} }}", text_list(&texts), lua_string(&tag)))
            }
            _ => Err(one_each.into()),
        }
    }

    /// Whether a call only gives a response with a cookie, and how it is written.
    pub(super) fn sets_cookie(&mut self, e: &Expr) -> Option<String> {
        match &e.kind {
            ExprKind::Call(f, _) => {
                let ExprKind::Name(name) = &f.bare().kind else { return None };
                let ours = matches!(name.as_str(), "setCookie" | "clearCookie")
                    && self.places.get(name).is_some_and(|(module, _)| module == WEB);
                ours.then(|| name.clone())
            }
            ExprKind::Method(base, name, _)
                if matches!(name.s.as_str(), "set" | "clear")
                    && matches!(base.bare().kind, ExprKind::Name(_) | ExprKind::Field(..)) =>
            {
                self.muted += 1;
                let t = self.check(base, None);
                self.muted -= 1;
                let ours = matches!(self.shallow(&t), Ty::Rec(id, _) if Some(id) == self.cookie_record());
                ours.then(|| name.s.clone())
            }
            _ => None,
        }
    }
}
