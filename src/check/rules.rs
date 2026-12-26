//! Rules on fields, as in `age: number with { min = 0, max = 150 }`. This checks the
//! rules themselves; `runtime/luajoon/rules.lua` applies them to data.

use super::{top_names, Checker, VarKind};
use crate::ast::*;
use crate::diag::Diag;
use crate::emit::lua_string;
use crate::lexer::unquote;
use crate::types::*;

/// Every rule, with the types it is for and an example.
const RULES: [(&str, &str, &str); 7] = [
    ("min", "a number, a string, a list or a map", "min = 1"),
    ("max", "a number, a string, a list or a map", "max = 80"),
    ("whole", "a number", "whole = true"),
    ("pattern", "a string", "pattern = \"%u%d+\""),
    ("format", "a string or a `Time`", "format = \"email\""),
    ("check", "any type", "check = isCode"),
    ("description", "any type", "description = \"in euros\""),
];

/// `rules.lua` knows what each means.
const FORMATS: [&str; 3] = ["email", "url", "uuid"];

/// Numbers since 1970 that a `Time` can be outside the program.
const UNITS: [&str; 2] = ["seconds", "milliseconds"];

pub fn is_rule(option: &str) -> bool {
    RULES.iter().any(|(name, ..)| *name == option)
}

/// Whether a rule makes sense for a type.
fn fits(rule: &str, t: &Ty) -> bool {
    match (rule, t.readable().bare()) {
        ("check" | "description", _) | (_, Ty::Bad) => true,
        ("min" | "max", t) => matches!(t, Ty::Num | Ty::Str | Ty::Array(_) | Ty::Map(..)),
        ("whole", t) => t == Ty::Num,
        (_, t) => t == Ty::Str,
    }
}

pub(super) fn number(literal: &str) -> Option<f64> {
    let (sign, digits) = literal.strip_prefix('-').map_or((1.0, literal), |rest| (-1.0, rest));
    let hex = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X"));
    let n = match hex {
        Some(hex) => u32::from_str_radix(hex, 16).ok().map(f64::from),
        None => digits.parse().ok(),
    };
    n.filter(|n: &f64| n.is_finite()).map(|n| sign * n)
}

/// The end of a set such as `[%w_]`, which starts at `at`.
fn end_of_set(p: &[u8], mut at: usize) -> Option<usize> {
    at += if p.get(at + 1) == Some(&b'^') { 2 } else { 1 };
    let first = at;
    loop {
        match p.get(at)? {
            b']' if at > first => return Some(at + 1),
            b'%' => at += 2,
            _ => at += 1,
        }
    }
}

/// What Lua would say about a pattern once it gets to the mistake, and what comes from
/// regular expressions.
fn pattern_problem(pattern: &str) -> Option<String> {
    let p = pattern.as_bytes();
    // The groups, and whether each has ended.
    let mut groups: Vec<bool> = Vec::new();
    let mut at = 0;
    while at < p.len() {
        match p[at] {
            b'%' => match p.get(at + 1) {
                None => return Some("it ends with `%`; write `%%` for a percent sign".into()),
                Some(b'b') if p.len() < at + 4 => return Some("`%b` needs two characters, as in `%b()`".into()),
                Some(b'b') => at += 4,
                Some(b'f') if p.get(at + 2) != Some(&b'[') => {
                    return Some("`%f` needs a set, as in `%f[%w]`".into());
                }
                Some(c @ b'0'..=b'9') => {
                    let closed = (*c as usize).checked_sub(b'1' as usize).and_then(|i| groups.get(i));
                    if closed != Some(&true) {
                        return Some(format!("there is no group before it for `%{}`", *c as char));
                    }
                    at += 2;
                }
                Some(_) => at += 2,
            },
            b'[' => match end_of_set(p, at) {
                Some(end) => at = end,
                None => return Some("a `[` has no `]`".into()),
            },
            b'(' => {
                groups.push(false);
                at += 1;
            }
            b')' => {
                match groups.iter_mut().rev().find(|closed| !**closed) {
                    Some(closed) => *closed = true,
                    None => return Some("a `)` has no `(`".into()),
                }
                at += 1;
            }
            b'|' => {
                return Some(
                    "Lua's patterns have no `|`; use `check` with a function, or `%|` for the character".into(),
                )
            }
            b'{' if p.get(at + 1).is_some_and(u8::is_ascii_digit) => {
                return Some("Lua's patterns have no `{2}`; repeat the part, or write `%{` for the character".into())
            }
            _ => at += 1,
        }
    }
    groups.contains(&false).then(|| "a `(` has no `)`".into())
}

fn show_number(n: f64) -> String {
    format!("{n}")
}

fn count(n: f64, one: &str, many: &str) -> String {
    format!("{} {}", show_number(n), if n == 1.0 { one } else { many })
}

impl Checker<'_> {
    /// Check the rules of a record that derives something, and keep them.
    pub(super) fn rules(&mut self, d: &TypeDecl, id: u32) {
        let own = self.world.records[id as usize].derives.iter().any(|k| !super::derive::KINDS.contains(&k.as_str()));
        for (field, options) in &d.options {
            let Some(ty) = self.world.records[id as usize].field(&field.s).map(Ty::non_nil) else { continue };
            let mut rules = Rules::default();
            let mut lua = Vec::new();
            for (name, value) in options {
                if !is_rule(&name.s) {
                    if let OptionValue::Name(n) = value {
                        self.error(n.span, "only `check` takes a function; write text in quotes");
                    } else if !own {
                        let all: Vec<String> = RULES.iter().map(|(n, ..)| n.to_string()).collect();
                        let hint = self.hint_member(&name.s, all.iter()).map(|h| h.replace("it has", "the rules are"));
                        self.error_hint(name.span, format!("there is no rule `{}`", name.s), hint);
                    }
                    continue;
                }
                let is_time = self.time_kind(&ty) == Some("time");
                if name.s == "format" && is_time {
                    let unit = match value {
                        OptionValue::Literal(s) if s.starts_with(['"', '\'']) => unquote(s).0,
                        _ => String::new(),
                    };
                    if UNITS.contains(&unit.as_str()) {
                        rules.unit = Some(unit);
                    } else {
                        let d = Diag::new(name.span, "`format` of a `Time` can be \"seconds\", \"milliseconds\"");
                        self.report(d.note("without it, a time is a text such as \"2026-12-24T21:31:52Z\""));
                    }
                    continue;
                }
                if !fits(&name.s, &ty) {
                    let (_, types, _) = RULES.iter().find(|(n, ..)| *n == name.s).expect("a rule");
                    let msg = format!("`{}` is a rule for {types}, not for `{}`", name.s, self.world.show(&ty));
                    self.error(name.span, msg);
                    continue;
                }
                match self.rule(name, value, &ty, &mut rules) {
                    Ok(Some(text)) => lua.push(format!("{} = {text}", name.s)),
                    Ok(None) => {}
                    Err(why) => {
                        let (.., example) = RULES.iter().find(|(n, ..)| *n == name.s).expect("a rule");
                        let d = Diag::new(name.span, format!("`{}` {why}", name.s));
                        self.report(d.note(format!("it looks like `{example}`")));
                    }
                }
            }
            if let (Some(min), Some(max)) = (rules.min, rules.max) {
                if min > max {
                    let msg = format!("nothing fits `{}`, because `min` is more than `max`", field.s);
                    self.error(field.span, msg);
                }
            }
            rules.lua = lua.join(", ");
            self.world.rules.insert((id, field.s.clone()), rules);
        }
    }

    /// One rule as Lua, or what is wrong with its value. A function is left for later,
    /// because its type isn't known yet.
    fn rule(&self, name: &Name, value: &OptionValue, ty: &Ty, rules: &mut Rules) -> Result<Option<String>, String> {
        let literal = match (name.s.as_str(), value) {
            ("check", OptionValue::Name(_)) => return Ok(None),
            ("check", _) => return Err("takes the name of a function".into()),
            (_, OptionValue::Name(_)) => return Err("takes a value, not a name".into()),
            (_, OptionValue::Literal(s)) => s,
        };
        let text = || literal.starts_with(['"', '\'', '[']).then(|| unquote(literal).0);
        match name.s.as_str() {
            "min" | "max" => {
                let n = number(literal).ok_or("takes a number")?;
                if ty.plain() != Ty::Num && (n < 0.0 || n.fract() != 0.0) {
                    return Err("is a length here, so it takes a whole number that isn't negative".into());
                }
                *(if name.s == "min" { &mut rules.min } else { &mut rules.max }) = Some(n);
                Ok(Some(literal.clone()))
            }
            "whole" if literal == "true" => {
                rules.whole = true;
                Ok(Some(literal.clone()))
            }
            "whole" => Err("can only be `true`; leave it out otherwise".into()),
            "pattern" => {
                let pattern = text().ok_or("takes a pattern in quotes")?;
                match pattern_problem(&pattern) {
                    Some(why) => Err(format!("isn't a pattern that Lua knows: {why}")),
                    None => Ok(Some(lua_string(&pattern))),
                }
            }
            // For the JSON Schema. It asks nothing of a value.
            "description" => Ok(Some(lua_string(&text().ok_or("takes text in quotes")?))),
            _ => match text().filter(|t| FORMATS.contains(&t.as_str())) {
                Some(format) => Ok(Some(lua_string(&format))),
                None => Err(format!("can be {}", FORMATS.map(|f| format!("\"{f}\"")).join(", "))),
            },
        }
    }

    /// Check the functions after `check =`, once their types are known.
    pub(super) fn check_rules(&mut self, ast: &Module) {
        for d in &ast.types {
            let Some(super::TypeDef::Record(id)) = self.types.get(&d.name.s).cloned() else { continue };
            for (field, options) in &d.options {
                let function = options.iter().find_map(|(n, v)| match v {
                    OptionValue::Name(f) if n.s == "check" => Some(f),
                    _ => None,
                });
                let ty = self.world.records[id as usize].field(&field.s).map(Ty::non_nil);
                if let (Some(f), Some(ty), true) = (function, ty, self.world.rules.contains_key(&(id, field.s.clone())))
                {
                    if self.can_check(f, &ty) {
                        self.notes.checks.push((d.name.s.clone(), field.s.clone(), f.s.clone()));
                    }
                }
            }
        }
    }

    fn can_check(&mut self, f: &Name, ty: &Ty) -> bool {
        let Some(var) = self.find_var(&f.s) else {
            let hint = self.hint_name(&f.s);
            self.error_hint(f.span, format!("`{}` isn't defined", f.s), hint);
            return false;
        };
        self.mark_var(f, var);
        let function = match self.vars[var].ty.clone() {
            Ty::Bad => return false,
            Ty::Fn(function) if self.vars[var].kind != VarKind::Local && self.vars[var].kind != VarKind::Const => {
                function
            }
            _ => {
                let d = Diag::new(f.span, format!("`{}` isn't a function written with `fn` or imported", f.s));
                self.report(d.note("a check is one that takes the value, such as `fn isCode(text: string): boolean`"));
                return false;
            }
        };
        let answers = match function.rets.as_slice() {
            [t] => *t == Ty::Bool || self.sub(t, &Ty::Str.opt()).is_ok(),
            _ => false,
        };
        let want = FnTy { params: vec![ty.clone()], rets: function.rets.clone(), ..NO_FN };
        if !answers || self.sub_fn(&function, &want).is_err() {
            let shown = self.world.show(ty);
            let d = Diag::new(f.span, format!("`{}` can't check this field", f.s));
            let d = d.note(format!("a check is `fn(value: {shown}): boolean`, which gives true if the value is fine"));
            let d =
                d.note(format!("or `fn(value: {shown}): string?`, which says what is wrong, as in \"must be new\""));
            self.report(d.note("it can't fail, wait or use services"));
            return false;
        }
        if matches!(self.vars[var].kind, VarKind::Fn) {
            self.notes.forward.insert(f.s.clone());
        }
        true
    }

    /// A constant that reads a record may need the functions that check it.
    pub(super) fn use_checks(&mut self, stats: &[TopStat]) {
        let texts = self.types.iter().filter_map(|(name, t)| match t {
            super::TypeDef::Record(id) if self.world.records[*id as usize].derives("Text") => Some(name.clone()),
            _ => None,
        });
        let texts: Vec<String> = texts.collect();
        let converts = |f: &str| texts.iter().any(|t| f == format!("{t}.fromText") || f == format!("{t}:toText"));
        let is_check = |t: &TopStat| {
            top_names(&t.stat).iter().any(|n| self.notes.checks.iter().any(|(.., f)| *f == n.s) || converts(&n.s))
        };
        let checks: Vec<usize> = (0..stats.len()).filter(|i| is_check(&stats[*i])).collect();
        if checks.is_empty() {
            return;
        }
        for (i, top) in stats.iter().enumerate() {
            let scan = crate::scan::Scan::stat(&top.stat);
            let names = scan.names;
            if scan.casts || self.notes.made.iter().any(|(n, ..)| names.contains(n)) {
                self.uses.entry(i).or_default().extend(&checks);
            }
        }
    }

    /// Compare what the program itself writes in a record with the rules.
    pub(super) fn rules_for(&mut self, record: u32, items: &[Item]) {
        for item in items {
            let Item::Named(name, value) = item else { continue };
            let Some(rules) = self.world.rules.get(&(record, name.s.clone())) else { continue };
            let literal = match &value.kind {
                ExprKind::Num(n) => number(n),
                ExprKind::Unary("-", e) => match &e.kind {
                    ExprKind::Num(n) => number(n).map(|n| -n),
                    _ => None,
                },
                _ => None,
            };
            let broken = if let Some(n) = literal {
                let but = format!("but is {}", show_number(n));
                match (rules.min, rules.max) {
                    (Some(min), _) if n < min => Some(format!("must be at least {}, {but}", show_number(min))),
                    (_, Some(max)) if n > max => Some(format!("must be at most {}, {but}", show_number(max))),
                    _ if rules.whole && n.fract() != 0.0 => Some(format!("must be a whole number, {but}")),
                    _ => None,
                }
            } else if let ExprKind::Str(raw) = &value.kind {
                let n = unquote(raw).0.chars().count() as f64;
                let has = |least: &str, limit: f64| {
                    Some(format!("must have {least} {}, but has {n}", count(limit, "character", "characters")))
                };
                match (rules.min, rules.max) {
                    (Some(min), _) if n < min => has("at least", min),
                    (_, Some(max)) if n > max => has("at most", max),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(broken) = broken {
                self.error(value.span, format!("`{}` {broken}", name.s));
            }
        }
    }
}

pub(super) const NO_FN: FnTy = FnTy {
    generics: Vec::new(),
    params: Vec::new(),
    variadic: None,
    rets: Vec::new(),
    eff: Eff { errs: Set::new(), err_vars: Set::new(), svcs: Set::new(), svc_vars: Set::new(), fiber: false },
};

#[cfg(test)]
mod tests {
    use super::{number, pattern_problem};

    #[test]
    fn finds_mistakes_in_patterns() {
        for good in ["", "%u%d+", "[%w_-]+", "[]]", "[^]%]]", "(%a)%1", "%b()", "%f[%w]x", "a%|b", "{x}", "^%d%d$"] {
            assert_eq!(pattern_problem(good), None, "{good}");
        }
        for bad in ["%", "a[", "[%]", "(a", "a)", "(%1)", "%2", "%b(", "%fx", "a|b", "a{3}"] {
            assert!(pattern_problem(bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn reads_numbers() {
        assert_eq!(number("-1.5e2"), Some(-150.0));
        assert_eq!(number("0xff"), Some(255.0));
        assert_eq!(number("\"1\""), None);
    }
}
