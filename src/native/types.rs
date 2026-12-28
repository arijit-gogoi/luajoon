//! The types that Rust and LuaJoon both know.

use quote::ToTokens;
use syn::{GenericArgument, PathArguments, Type as Rust};

use super::problem;
use crate::diag::Diag;

#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    /// `f64` or `f32`.
    Number(String),
    /// The name of a type for whole numbers.
    Whole(String),
    Boolean,
    Text,
    /// Any bytes, which are a text in Lua.
    Bytes,
    List(Box<Type>),
    /// The first is the Rust type, such as `HashMap`.
    Map(Box<Type>),
    Optional(Box<Type>),
    Record(String),
}

/// How a function takes a value.
#[derive(Clone, Copy, PartialEq)]
enum Taken {
    Whole,
    Borrowed,
    /// `Option<&str>`.
    BorrowedInside,
}

/// A type of an argument.
pub struct Argument {
    pub t: Type,
    taken: Taken,
}

/// The last part of a type's path, if it is one.
fn last(t: &Rust) -> Option<&syn::PathSegment> {
    match t {
        Rust::Path(p) if p.qself.is_none() => p.path.segments.last(),
        Rust::Paren(p) => last(&p.elem),
        _ => None,
    }
}

pub fn is(t: &Rust, name: &str) -> bool {
    last(t).is_some_and(|s| s.ident == name)
}

/// The types in `name<A, B>`.
pub fn arguments<'a, const N: usize>(t: &'a Rust, name: &str) -> Option<[&'a Rust; N]> {
    let segment = last(t).filter(|s| s.ident == name)?;
    let PathArguments::AngleBracketed(inside) = &segment.arguments else { return None };
    let all: Vec<&Rust> =
        inside.args.iter().filter_map(|a| if let GenericArgument::Type(t) = a { Some(t) } else { None }).collect();
    all.try_into().ok()
}

fn written(t: &Rust) -> String {
    let text = t.to_token_stream().to_string();
    text.replace(" < ", "<").replace(" >", ">").replace("& ", "&").replace(" ,", ",").replace(" :: ", "::")
}

/// Reads the types of a file.
pub struct Reader {
    records: Vec<String>,
}

impl Reader {
    pub fn new(records: impl Iterator<Item = String>) -> Reader {
        Reader { records: records.collect() }
    }

    pub fn read(&self, t: &Rust) -> Result<Argument, Diag> {
        if let Rust::Reference(r) = t {
            if r.mutability.is_some() {
                let d = problem(t, "LuaJoon gives a copy, so Rust can't change it for the caller");
                return Err(d.note("return the new value instead"));
            }
            return Ok(Argument { t: self.unsized_or(&r.elem)?, taken: Taken::Borrowed });
        }
        if let Some([Rust::Reference(r)]) = arguments(t, "Option") {
            if matches!(&*r.elem, Rust::Slice(_)) || is(&r.elem, "str") {
                let t = Type::Optional(Box::new(self.unsized_or(&r.elem)?));
                return Ok(Argument { t, taken: Taken::BorrowedInside });
            }
        }
        Ok(Argument { t: self.owned(t)?, taken: Taken::Whole })
    }

    /// What can stand after `&`.
    fn unsized_or(&self, t: &Rust) -> Result<Type, Diag> {
        match t {
            Rust::Slice(s) => self.list(&s.elem),
            _ if is(t, "str") => Ok(Type::Text),
            _ => self.owned(t),
        }
    }

    fn list(&self, of: &Rust) -> Result<Type, Diag> {
        if is(of, "u8") {
            return Ok(Type::Bytes);
        }
        Ok(Type::List(Box::new(self.present(of, "a list")?)))
    }

    /// A type without nil, which can't be inside a table.
    fn present(&self, t: &Rust, place: &str) -> Result<Type, Diag> {
        match self.owned(t)? {
            Type::Optional(_) => Err(problem(t, format!("in LuaJoon, {place} can't hold nil, which `None` would be"))),
            found => Ok(found),
        }
    }

    fn owned(&self, t: &Rust) -> Result<Type, Diag> {
        if let Some([inside]) = arguments(t, "Vec") {
            return self.list(inside);
        }
        if let Some([inside]) = arguments(t, "Option") {
            return Ok(Type::Optional(Box::new(self.present(inside, "another optional value")?)));
        }
        for map in ["HashMap", "BTreeMap"] {
            if let Some([key, value]) = arguments(t, map) {
                if !is(key, "String") {
                    return Err(problem(key, "the keys of a map must be a `String` for LuaJoon"));
                }
                return Ok(Type::Map(Box::new(self.present(value, "a map")?)));
            }
        }
        let name = match last(t) {
            Some(s) if s.arguments.is_empty() => s.ident.to_string(),
            _ => String::new(),
        };
        Ok(match name.as_str() {
            "f64" | "f32" => Type::Number(name),
            "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" => Type::Whole(name),
            "bool" => Type::Boolean,
            "String" => Type::Text,
            _ if self.records.contains(&name) => Type::Record(name),
            _ => {
                let d = problem(t, format!("LuaJoon has no type for `{}`", written(t)));
                return Err(d.note(
                    "it knows numbers, `bool`, `String`, `Vec`, `Option`, `HashMap<String, _>` and structs of the same file",
                ));
            }
        })
    }
}

impl Argument {
    /// The type of a field, which Rust owns.
    pub fn owned(self, at: &Rust) -> Result<Type, Diag> {
        if self.taken == Taken::Whole {
            return Ok(self.t);
        }
        Err(problem(at, "the fields of what goes to LuaJoon can't borrow; use `String` or `Vec`"))
    }

    /// The type of a result, which is copied and can be borrowed.
    pub fn returned(self, at: &Rust) -> Result<Type, Diag> {
        let small = matches!(self.t, Type::Number(_) | Type::Whole(_) | Type::Boolean);
        if self.taken == Taken::Borrowed && small {
            return Err(problem(at, "this is small enough to give without `&`"));
        }
        Ok(self.t)
    }

    /// The Rust that gives a value of this type to the function.
    pub fn pass(&self, value: &str) -> String {
        match self.taken {
            Taken::Whole => value.to_string(),
            Taken::Borrowed => format!("&{value}"),
            Taken::BorrowedInside => format!("{value}.as_deref()"),
        }
    }
}

/// How a value goes from one side to the other.
pub trait Codec {
    /// The codec in `runtime/luajoon/native.lua`.
    fn lua(&self) -> String;
    /// Rust that reads one from `r`, as a `Result`.
    fn read(&self) -> String;
    /// Rust that writes a reference to one to `w`.
    fn write(&self, value: &str) -> String;
}

impl Type {
    pub fn joon(&self) -> String {
        match self {
            Type::Number(_) => "number".into(),
            Type::Whole(_) => "integer".into(),
            Type::Boolean => "boolean".into(),
            Type::Text | Type::Bytes => "string".into(),
            Type::List(t) => t.joon() + "[]",
            Type::Map(t) => format!("{{[string]: {}}}", t.joon()),
            Type::Optional(t) => t.joon() + "?",
            Type::Record(name) => name.clone(),
        }
    }

    /// The names of the records in it.
    pub fn records(&self) -> Vec<String> {
        match self {
            Type::List(t) | Type::Map(t) | Type::Optional(t) => t.records(),
            Type::Record(name) => vec![name.clone()],
            _ => Vec::new(),
        }
    }
}

impl Codec for Type {
    fn lua(&self) -> String {
        match self {
            Type::Number(_) | Type::Whole(_) => "N.number".into(),
            Type::Boolean => "N.boolean".into(),
            Type::Text | Type::Bytes => "N.text".into(),
            Type::List(t) => format!("N.list({})", t.lua()),
            Type::Map(t) => format!("N.map({})", t.lua()),
            Type::Optional(t) => format!("N.optional({})", t.lua()),
            Type::Record(name) => format!("N.record(R, \"{name}\")"),
        }
    }

    fn read(&self) -> String {
        match self {
            Type::Number(t) => format!("r.number().map(|n| n as {t})"),
            Type::Whole(t) => format!("r.whole::<{t}>()"),
            Type::Boolean => "r.boolean()".into(),
            Type::Text => "r.text()".into(),
            Type::Bytes => "r.bytes()".into(),
            Type::List(t) => format!("r.list(|r| {})", t.read()),
            Type::Map(t) => format!("r.map(|r| {})", t.read()),
            Type::Optional(t) => format!("r.optional(|r| {})", t.read()),
            Type::Record(name) => format!("read_{name}(r)"),
        }
    }

    fn write(&self, v: &str) -> String {
        match self {
            Type::Number(_) => format!("w.number(f64::from(*{v}));"),
            Type::Whole(_) => format!("w.whole(*{v})?;"),
            Type::Boolean => format!("w.boolean(*{v});"),
            Type::Text => format!("w.text({v});"),
            Type::Bytes => format!("w.bytes({v});"),
            Type::List(t) => format!("w.count({v}.len()); for v in {v}.iter() {{ {} }}", t.write("v")),
            Type::Map(t) => {
                format!("w.count({v}.len()); for (k, v) in {v}.iter() {{ w.text(k); {} }}", t.write("v"))
            }
            Type::Optional(t) => {
                format!("if let Some(v) = {v} {{ w.count(1); {} }} else {{ w.count(0); }}", t.write("v"))
            }
            Type::Record(name) => format!("write_{name}(w, {v})?;"),
        }
    }
}
