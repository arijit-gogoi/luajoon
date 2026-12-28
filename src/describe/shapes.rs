//! The types in a description, as `runtime/luajoon/schema.lua` reads them.

use std::collections::{HashMap, HashSet};

use super::Part;
use crate::emit::lua_string;
use crate::lsp::comment_above;
use crate::types::*;

/// A record, an enum or an error that gets a schema with a name.
struct Shape {
    ty: Ty,
    /// Written as `toJson` does it and `fromJson` reads it. The JSON of `encode(value)` has
    /// the program's own names for fields, and every time as text.
    derived: bool,
    name: String,
    /// The module and name that declare it.
    from: (String, String),
    fields: String,
}

pub struct Shapes<'a> {
    world: &'a World,
    kinds: Vec<String>,
    shapes: Vec<Shape>,
    names: HashSet<String>,
}

/// Letters and digits of a type, as `PageNote` for `Page<Note>`.
fn plain(shown: &str) -> String {
    let words = shown.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty());
    words.map(|w| w[..1].to_ascii_uppercase() + &w[1..]).collect()
}

fn choice<'t>(texts: impl Iterator<Item = &'t String>) -> String {
    format!("{{ choice = {{ {} }} }}", texts.map(|t| lua_string(t)).collect::<Vec<_>>().join(", "))
}

/// Whether only LuaJoon's own code can make such a record.
fn closed(decl: &Decl) -> bool {
    decl.fields.iter().any(|(_, t)| *t == Ty::Never)
}

impl<'a> Shapes<'a> {
    pub fn new(world: &'a World) -> Shapes<'a> {
        Shapes { world, kinds: Vec::new(), shapes: Vec::new(), names: HashSet::new() }
    }

    /// Ask for the schema of a type, and give its number.
    pub fn kind(&mut self, t: &Ty, derived: bool) -> u32 {
        let kind = self.describe(t, derived);
        self.keep(kind)
    }

    /// The same for a record, with its fields instead of its name.
    pub fn fields(&mut self, t: &Ty) -> u32 {
        let kind = match t {
            Ty::Rec(id, args) => format!("{{ fields = {} }}", self.record_fields(*id, args, true)),
            _ => "{ fields = {} }".to_string(),
        };
        self.keep(kind)
    }

    fn keep(&mut self, kind: String) -> u32 {
        let at = self.kinds.iter().position(|k| *k == kind).unwrap_or_else(|| {
            self.kinds.push(kind);
            self.kinds.len() - 1
        });
        at as u32
    }

    /// Whether `toJson` writes this in another way than `encode(value)`.
    fn differs(&self, t: &Ty, seen: &mut Vec<u32>) -> bool {
        match t {
            Ty::Opt(t) | Ty::Array(t) | Ty::Read(t) | Ty::Map(_, t) => self.differs(t, seen),
            Ty::Union(all) => all.iter().any(|(id, args)| self.differs(&Ty::Rec(*id, args.clone()), seen)),
            Ty::Rec(id, args) => {
                if seen.contains(id) {
                    return false;
                }
                seen.push(*id);
                let decl = &self.world.records[*id as usize];
                let unit = |n: &String| self.world.rules.get(&(*id, n.clone())).is_some_and(|r| r.unit.is_some());
                !decl.renamed.is_empty()
                    || args.iter().any(|t| self.differs(t, seen))
                    || decl.fields.iter().any(|(n, t)| unit(n) || self.differs(t, seen))
            }
            _ => false,
        }
    }

    fn describe(&mut self, t: &Ty, derived: bool) -> String {
        match t {
            Ty::Nil => "\"null\"".into(),
            Ty::Bool => "\"boolean\"".into(),
            Ty::Num => "\"number\"".into(),
            Ty::Int => "\"integer\"".into(),
            Ty::Str => "\"string\"".into(),
            Ty::New(_, base) => self.describe(base, derived),
            Ty::Read(t) => self.describe(t, derived),
            Ty::Opt(t) => match self.describe(t, derived) {
                kind if kind == "\"unknown\"" => kind,
                kind => format!("{{ optional = {kind} }}"),
            },
            Ty::EmptyTable => "{ list = \"unknown\" }".into(),
            Ty::Array(t) => format!("{{ list = {} }}", self.describe(t, derived)),
            Ty::Map(k, v) => {
                let v = self.describe(v, derived);
                match &**k {
                    Ty::Texts(all) => {
                        let keys: Vec<String> = all.iter().map(|t| lua_string(t)).collect();
                        format!("{{ map = {v}, keys = {{ {} }} }}", keys.join(", "))
                    }
                    _ => format!("{{ map = {v} }}"),
                }
            }
            Ty::Texts(all) => choice(all.iter()),
            Ty::Rec(id, args) => self.record(*id, args, derived),
            Ty::Union(all) => match (self.world.whole_enum(all), self.world.tag_field(all)) {
                (Some(whole), Some(_)) if whole == *t => format!("{{ record = {} }}", self.shape(t, derived)),
                _ => format!("{{ union = {{ {} }} }}", self.cases(all, derived)),
            },
            Ty::Errs(all, _) if all.len() == 1 => format!("{{ record = {} }}", self.shape(t, derived)),
            Ty::Errs(all, _) if !all.is_empty() => {
                let one = |id: &u32| {
                    let shape = self.shape(&Ty::Errs(Set::from([*id]), Set::new()), derived);
                    format!("{{ nil, {shape} }}")
                };
                format!("{{ union = {{ {} }} }}", all.iter().map(one).collect::<Vec<_>>().join(", "))
            }
            _ => "\"unknown\"".into(),
        }
    }

    /// The cases of an enum, each with its text.
    fn cases(&mut self, all: &[(u32, Vec<Ty>)], derived: bool) -> String {
        let one = |(id, args): &(u32, Vec<Ty>)| {
            let shape = self.shape(&Ty::Rec(*id, args.clone()), derived);
            format!("{{ {}, {shape} }}", lua_string(self.world.case_text(*id)))
        };
        all.iter().map(one).collect::<Vec<_>>().join(", ")
    }

    fn record(&mut self, id: u32, args: &[Ty], derived: bool) -> String {
        let decl = &self.world.records[id as usize];
        let inside = |c: &mut Self, i: usize| args.get(i).map_or("\"unknown\"".into(), |t| c.describe(t, derived));
        match (decl.module.as_str(), decl.name.as_str()) {
            ("luajoon.time", "Date") => "\"date\"".into(),
            ("luajoon.time", "Time") => "\"time\"".into(),
            ("luajoon.config", "Secret") => "\"string\"".into(),
            ("luajoon.collections", "Set" | "Queue" | "PriorityQueue") => format!("{{ list = {} }}", inside(self, 0)),
            ("luajoon.collections", "OrderedMap") => format!("{{ map = {} }}", inside(self, 1)),
            _ if decl.derives("Text") => format!("{{ text = {{}}, name = {} }}", lua_string(&decl.name)),
            _ if decl.interface || decl.native && (decl.has_own_methods() || closed(decl)) => "\"unknown\"".into(),
            // A row of a query, which has no name.
            ("", _) => format!("{{ fields = {} }}", self.record_fields(id, args, derived)),
            _ => format!("{{ record = {} }}", self.shape(&Ty::Rec(id, args.to_vec()), derived)),
        }
    }

    fn record_fields(&mut self, id: u32, args: &[Ty], derived: bool) -> String {
        let decl = &self.world.records[id as usize];
        let subst = Subst::for_generics(&decl.generics, args);
        let mut out = Vec::new();
        if let Some(case) = &decl.case {
            out.push(format!("{{ {}, {} }}", lua_string(&case.tag), choice([&case.text].into_iter())));
        }
        for (name, t) in &decl.fields {
            let rules = self.world.rules.get(&(id, name.clone()));
            let mut kind = self.describe(&subst.ty(t), derived);
            if let (true, Some(unit)) = (derived, rules.and_then(|r| r.unit.as_ref())) {
                kind = kind.replace("\"time\"", &lua_string(unit));
            }
            let renamed = decl.renamed.iter().find(|(n, _)| n == name).filter(|_| derived);
            let outside = renamed.map_or("nil".to_string(), |(_, n)| lua_string(n));
            let rules = rules.map_or("", |r| &r.lua);
            out.push(format!("{{ {}, {kind}, {outside}, rules = {{ {rules} }} }}", lua_string(name)));
        }
        format!("{{ {} }}", out.join(", "))
    }

    /// What the Lua code calls the schema of a record, an enum or an error.
    fn shape(&mut self, t: &Ty, derived: bool) -> String {
        let derived = derived && self.differs(t, &mut Vec::new());
        if let Some(at) = self.shapes.iter().position(|s| s.ty == *t && s.derived == derived) {
            return format!("r[{}]", at + 1);
        }
        let (decl, args) = match t {
            Ty::Rec(id, args) => (&self.world.records[*id as usize], args.clone()),
            Ty::Errs(all, _) => (&self.world.errors[*all.first().expect("one error") as usize], Vec::new()),
            Ty::Union(all) => {
                let (of, known) = self.world.enum_of(all).expect("an enum");
                let decl = &self.world.enums[of as usize].decl;
                (decl, decl.generics.iter().filter_map(|g| known.types.get(&g.id).cloned()).collect())
            }
            _ => unreachable!("nothing else has a name"),
        };
        let args: Vec<String> = args.iter().map(|a| plain(&self.world.show(a))).collect();
        let name = plain(&decl.name) + &args.concat();
        let with_module = plain(&decl.module) + &name;
        let others = (2..).map(|n| format!("{name}{n}"));
        let twin = self.shapes.iter().any(|s| s.ty == *t);
        let free = |n: &String| !self.names.contains(n);
        let mut all = [name.clone()].into_iter().chain((!twin).then_some(with_module)).chain(others);
        let name = all.find(free).expect("numbers go on");
        self.names.insert(name.clone());
        let at = self.shapes.len();
        // First, because it can contain itself.
        self.shapes.push(Shape {
            ty: t.clone(),
            derived,
            name,
            from: (decl.module.clone(), decl.name.clone()),
            fields: String::new(),
        });
        let fields = match t {
            Ty::Rec(id, args) => self.record_fields(*id, args, derived),
            Ty::Union(all) => {
                let tag = self.world.tag_field(all).unwrap_or_default();
                format!("{{ union = {{ {} }}, tag = {} }}", self.cases(all, derived), lua_string(&tag))
            }
            _ => {
                let mut out = vec![format!("{{ \"_tag\", {} }}", choice([&decl.tag()].into_iter()))];
                for (name, t) in &decl.fields {
                    out.push(format!("{{ {}, {} }}", lua_string(name), self.describe(t, derived)));
                }
                format!("{{ {} }}", out.join(", "))
            }
        };
        self.shapes[at].fields = fields;
        format!("r[{}]", at + 1)
    }

    /// A function that gives all schemas as JSON.
    pub fn lua(&self) -> String {
        let mut out = format!(
            "return function()\nlocal r, d, n = {{}}, {{}}, {{}}\nfor i = 1, {} do r[i] = {{}} end\n",
            self.shapes.len()
        );
        for (i, s) in self.shapes.iter().enumerate() {
            out += &format!("d[r[{0}]], n[r[{0}]] = {1}, {2}\n", i + 1, s.fields, lua_string(&s.name));
        }
        out + &format!("return require(\"luajoon.schema\").components({{ {} }}, r, d, n)\nend\n", self.kinds.join(", "))
    }

    /// The comment above each declaration, by the name of its schema.
    pub fn comments(&self, parts: &[Part]) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for s in &self.shapes {
            let Some(part) = parts.iter().find(|p| p.name == s.from.0) else { continue };
            let Some(d) = part.ast.types.iter().find(|d| d.name.s == s.from.1) else { continue };
            let line = part.source.text.lines().nth(d.name.span.line as usize - 1).unwrap_or("").trim_start();
            let comment = comment_above(&part.source.text, d.name.span).trim().to_string();
            // One above a case written beside others is about something else.
            let alone = d.case.is_none() || line.starts_with(&d.name.s);
            if alone && !comment.is_empty() {
                out.insert(s.name.clone(), comment);
            }
        }
        out
    }
}
