//! `styles Card from "card.css"`: `Card.title` is the name of a class in that file.
//! `src/css.rs` reads the file.

use std::rc::Rc;

use super::Checker;
use crate::ast::*;
use crate::css::{one_off, Sheet};
use crate::diag::Diag;
use crate::emit::lua_string;
use crate::types::*;

/// A number that changes when the text does (FNV-1a), short enough for Lua's
/// numbers.
fn fingerprint(text: &str) -> u32 {
    text.bytes().fold(0x811c_9dc5, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

impl Checker<'_> {
    pub(super) fn declare_styles(&mut self, name: &Name, sheet: &Sheet) {
        let args = format!("\"{}\", {}, {}", sheet.prefix, lua_string(&sheet.css), fingerprint(&sheet.css));
        self.notes.made.push((name.s.clone(), "styles", args));
    }

    /// The class that `Card.title` names.
    pub(super) fn class(&mut self, sheet: Option<Rc<Sheet>>, base: &Expr, set: &str, name: &Name) -> Ty {
        self.find_type_at(&Name { s: set.to_string(), span: base.span });
        // The file's own errors are reported.
        let Some(sheet) = sheet else { return Ty::Bad };
        let all: Vec<(String, Ty)> = sheet.classes.keys().map(|k| (k.clone(), Ty::Str)).collect();
        self.complete_fields(&name.s, &all);
        let Some(class) = sheet.classes.get(&name.s) else {
            let mut d = Diag::new(name.span, format!("`{}` has no class for `{set}.{}`", sheet.path, name.s));
            if let Some(near) = sheet.classes.keys().find(|k| one_off(k, &name.s)) {
                d = d.note(format!("it has `{near}`"));
            }
            self.report(d);
            return Ty::Bad;
        };
        self.mark_field(name, &Ty::Str);
        self.notes.classes.insert(base.id, class.name.clone());
        Ty::Str
    }
}
