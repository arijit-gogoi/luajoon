//! What a `match` leaves out, once its cases look into fields: `Paid { express = true }`
//! takes some values of `Paid`, and together with `Paid { express = false }` all of them.
//!
//! This is Maranget's algorithm ("Warnings for pattern matching"). The cases are rows, and
//! each column is a part of the value. The first column is split by what can stand there,
//! and the fields that any row looks at become columns of their own.

use super::Checker;
use crate::emit::lua_string;
use crate::types::*;

/// What can be told apart without looking inside.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Head {
    Record(u32),
    Error(u32),
    Text(String),
    Num(String),
    Bool(bool),
    Nil,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Shape {
    Any,
    /// One of these, with fields of these shapes.
    Is(Vec<Head>, Vec<(String, Shape)>),
}

impl Shape {
    /// Whether a value with this head can have the shape.
    fn admits(&self, head: &Head) -> bool {
        match self {
            Shape::Any => true,
            Shape::Is(all, _) => all.contains(head),
        }
    }

    pub(super) fn fields(&self) -> &[(String, Shape)] {
        match self {
            Shape::Any => &[],
            Shape::Is(_, fields) => fields,
        }
    }

    fn field(&self, name: &str) -> Shape {
        self.fields().iter().find(|(n, _)| n == name).map_or(Shape::Any, |(_, s)| s.clone())
    }
}

impl Checker<'_> {
    /// What a value of this type can be, and whether it can also be something else, as any
    /// other number or a list.
    pub(super) fn heads(&self, t: &Ty) -> (Vec<Head>, bool) {
        let t = self.apply(t);
        let (mut all, open) = match t.non_nil() {
            Ty::Never => (Vec::new(), false),
            Ty::Bool => (vec![Head::Bool(true), Head::Bool(false)], false),
            Ty::Texts(all) => (all.into_iter().map(Head::Text).collect(), false),
            Ty::Errs(all, vars) => (all.into_iter().map(Head::Error).collect(), !vars.is_empty()),
            t @ (Ty::Rec(..) | Ty::Union(_)) => (t.members().iter().map(|(id, _)| Head::Record(*id)).collect(), false),
            _ => (Vec::new(), true),
        };
        if t.accepts_nil() {
            all.push(Head::Nil);
        }
        (all, open)
    }

    /// The type of a field, where the value is known to be `head`.
    fn field_in(&self, t: &Ty, head: &Head, name: &str) -> Ty {
        let of = match head {
            Head::Record(id) => self.apply(t).non_nil().members().into_iter().find(|(other, _)| other == id),
            Head::Error(id) => return self.world.errors[*id as usize].field(name).cloned().unwrap_or(Ty::Bad),
            _ => None,
        };
        let fields = of.map_or(Vec::new(), |(id, args)| self.fields_of(&Ty::Rec(id, args)));
        fields.into_iter().find(|(n, _)| n == name).map_or(Ty::Bad, |(_, t)| t)
    }

    fn show_head(&self, head: &Head) -> String {
        match head {
            Head::Record(id) => self.world.records[*id as usize].name.clone(),
            Head::Error(id) => self.world.errors[*id as usize].name.clone(),
            Head::Text(s) => lua_string(s),
            Head::Num(s) => s.clone(),
            Head::Bool(b) => b.to_string(),
            Head::Nil => "nil".into(),
        }
    }

    /// A value of the shape `of` that no row takes, as a pattern.
    pub(super) fn missing(&self, t: &Ty, rows: &[Shape], of: &Shape) -> Option<String> {
        let rows: Vec<Vec<Shape>> = rows.iter().map(|s| vec![s.clone()]).collect();
        self.missing_in(std::slice::from_ref(t), &rows, std::slice::from_ref(of)).map(|mut all| all.remove(0))
    }

    /// The same for several values side by side.
    fn missing_in(&self, types: &[Ty], rows: &[Vec<Shape>], of: &[Shape]) -> Option<Vec<String>> {
        let Some((t, types)) = types.split_first() else { return rows.is_empty().then(Vec::new) };
        let (heads, other) = match &of[0] {
            Shape::Is(all, _) => (all.clone(), false),
            Shape::Any if rows.iter().all(|r| r[0] == Shape::Any) => (Vec::new(), true),
            Shape::Any => self.heads(t),
        };
        if other {
            let rows: Vec<Vec<Shape>> = rows.iter().filter(|r| r[0] == Shape::Any).map(|r| r[1..].to_vec()).collect();
            if let Some(mut out) = self.missing_in(types, &rows, &of[1..]) {
                out.insert(0, "_".to_string());
                return Some(out);
            }
        }
        for head in heads {
            let rows: Vec<&Vec<Shape>> = rows.iter().filter(|r| r[0].admits(&head)).collect();
            let mut names: Vec<&str> = Vec::new();
            for (name, _) in rows.iter().map(|r| &r[0]).chain([&of[0]]).flat_map(Shape::fields) {
                if !names.contains(&name.as_str()) {
                    names.push(name);
                }
            }
            let inside = |row: &[Shape]| -> Vec<Shape> {
                names.iter().map(|n| row[0].field(n)).chain(row[1..].iter().cloned()).collect()
            };
            let of = inside(of);
            let rows: Vec<Vec<Shape>> = rows.iter().map(|r| inside(r)).collect();
            let all: Vec<Ty> = names.iter().map(|n| self.field_in(t, &head, n)).chain(types.iter().cloned()).collect();
            let Some(mut out) = self.missing_in(&all, &rows, &of) else { continue };
            let rest = out.split_off(names.len());
            let shown: Vec<String> =
                names.iter().zip(out).filter(|(_, s)| s != "_").map(|(n, s)| format!("{n} = {s}")).collect();
            let mut shown = if shown.is_empty() {
                self.show_head(&head)
            } else {
                format!("{} {{ {} }}", self.show_head(&head), shown.join(", "))
            };
            if shown.len() > 200 {
                shown = self.show_head(&head);
            }
            return Some([vec![shown], rest].concat());
        }
        None
    }

    /// What a field can still be in a case of the shape `own`, after the cases before it.
    pub(super) fn field_left(&self, whole: &Ty, head: &Head, rows: &[Shape], own: &Shape, name: &str) -> Ty {
        let t = self.apply(&self.field_in(whole, head, name));
        let can_be = |h: &Head| {
            let mut fields = own.fields().to_vec();
            fields.retain(|(n, _)| n != name);
            let asked = own.field(name);
            let inside = if asked.admits(h) { asked.fields().to_vec() } else { return false };
            fields.push((name.to_string(), Shape::Is(vec![h.clone()], inside)));
            self.missing(whole, rows, &Shape::Is(vec![head.clone()], fields)).is_some()
        };
        // Something that isn't listed, as any other text, can only be there if it wasn't asked for.
        let (heads, _) = self.heads(&t);
        let gone: Vec<Head> = heads.into_iter().filter(|h| !can_be(h)).collect();
        let some = match t.non_nil() {
            Ty::Texts(all) => {
                let all: std::collections::BTreeSet<String> =
                    all.into_iter().filter(|s| !gone.contains(&Head::Text(s.clone()))).collect();
                if all.is_empty() {
                    Ty::Never
                } else {
                    Ty::Texts(all)
                }
            }
            Ty::Union(all) => {
                Ty::records(all.into_iter().filter(|(id, _)| !gone.contains(&Head::Record(*id))).collect())
            }
            Ty::Rec(id, _) if gone.contains(&Head::Record(id)) => Ty::Never,
            some => some,
        };
        let nil = t.accepts_nil() && !gone.contains(&Head::Nil);
        // Only nil was asked for.
        let only_nil = matches!(own.field(name), Shape::Is(all, _) if all == [Head::Nil]);
        match (some, nil) {
            (_, true) if only_nil => Ty::Nil,
            (Ty::Never, false) => t,
            (some, true) => some.opt(),
            (some, false) => some,
        }
    }
}
