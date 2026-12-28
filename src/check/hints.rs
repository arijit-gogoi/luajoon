//! What to write instead: names that are close, where a name can be imported from,
//! and what other languages call the same thing.

use super::*;

/// Lua's coroutines would get in the way of fibers, which are coroutines too.
pub(crate) const COROUTINES: &str = "LuaJoon has fibers instead: a call waits by itself, and `all`, `forEach` \
    and `start` in `luajoon.std` run things side by side; `luajoon guide` says which to use, \
    and how to call a Lua file if only a coroutine will do";

/// Names from other languages, and what to write here.
const NAMES: &[(&str, &str)] = &[
    ("null", "write `nil`"),
    ("None", "write `nil`"),
    ("undefined", "write `nil`"),
    ("NULL", "write `nil`"),
    ("True", "write `true`"),
    ("False", "write `false`"),
    ("require", "write `import { name } from \"module\"` at the top of the file"),
    ("console", "write `print(...)`"),
    ("printf", "write `print(string.format(...))`"),
    ("len", "write `#list`"),
    ("str", "write `tostring(x)`"),
    ("int", "write `math.floor(x)`, or `tonumber(text)`"),
    ("typeof", "write `type(x)`"),
    ("unpack", "write `f(...list)`"),
    ("select", "name the parameter, as in `...parts: string`; `parts` is then a list"),
    ("setmetatable", "LuaJoon has no metatables; write methods, as in `fn User:greet() ... end`"),
    ("rawget", "LuaJoon has no metatables, so `t[key]` is the same"),
    ("next", "write `for k, v in pairs(map) do ... end`"),
    ("self", "only a method has it, as in `fn User:greet() ... end`, with a colon"),
    ("this", "write `self`, in a method such as `fn User:greet() ... end`"),
    ("xpcall", "write `pcall`, which catches bugs; for expected errors, write `fail` and `match`"),
    ("coroutine", COROUTINES),
    ("debug", "print what you want to know; an error in the program names its line"),
    ("JSON", "derive it, as in `record Note derives Json`, or import `encode` from `luajoon.json`"),
];

const TYPES: &[(&str, &str)] = &[
    ("int", "write `integer`"),
    ("Integer", "write `integer`"),
    ("Int", "write `integer`"),
    ("float", "write `number`"),
    ("double", "write `number`"),
    ("Number", "write `number`"),
    ("bool", "write `boolean`"),
    ("Boolean", "write `boolean`"),
    ("str", "write `string`"),
    ("String", "write `string`"),
    ("any", "write `unknown`, and check what it is with `as` where it is used"),
    ("void", "leave the result type out"),
    ("unit", "leave the result type out"),
    ("null", "write `nil`, or `T?` for something that may be nil"),
    ("undefined", "write `nil`, or `T?` for something that may be nil"),
    ("Array", "write `T[]`"),
    ("List", "write `T[]`"),
    ("Vec", "write `T[]`"),
    ("Map", "write `{[string]: T}`"),
    ("Dict", "write `{[string]: T}`"),
    ("HashMap", "write `{[string]: T}`"),
    ("Record", "write `{[string]: T}`, or declare a `record`"),
    ("Set", "write `{[string]: boolean}`"),
    ("table", "write `T[]`, `{[string]: T}`, or declare a `record`"),
    ("object", "declare a `record`, or write `{[string]: unknown}`"),
    ("Option", "write `T?`"),
    ("Optional", "write `T?`"),
    ("Promise", "write `T`; calling a function waits for its result"),
    ("Result", "write `T`, and the errors after `fails`"),
    ("function", "write a type such as `fn(string): number`"),
    ("Function", "write a type such as `fn(string): number`"),
];

const LIST: &[(&str, &str)] = &[
    ("length", "write `#list`"),
    ("len", "write `#list`"),
    ("size", "write `#list`"),
    ("push", "write `table.insert(list, value)`"),
    ("append", "write `table.insert(list, value)`"),
    ("insert", "write `table.insert(list, value)`"),
    ("pop", "write `table.remove(list)`"),
    ("remove", "write `table.remove(list, position)`"),
    ("join", "write `table.concat(list, \", \")`"),
    ("concat", "write `table.concat(list, \", \")`"),
    ("sort", "write `table.sort(list, fn(a, b) => a < b)`"),
    ("first", "write `list[1]`"),
    ("last", "write `list[#list]`"),
];

/// What others call the methods that lists and iterators share.
const EACH: &[(&str, &str)] = &[
    ("forEach", "write `for value in list do ... end`; `forEach` in `luajoon.std` does all at once"),
    ("each", "write `for value in list do ... end`"),
    ("reduce", "write `:fold(0, fn(sum, x) => sum + x)`, with the start first"),
    ("sum", "write `:fold(0, fn(sum, x) => sum + x)`"),
    ("some", "write `:any(...)`"),
    ("every", "write `:all(...)`"),
    ("contains", "write `:any(fn(x) => x == value)`"),
    ("includes", "write `:any(fn(x) => x == value)`"),
    ("skip", "write `:drop(count)`"),
    ("limit", "write `:take(count)`"),
    ("slice", "write `:drop(from - 1):take(count)`"),
    ("where", "write `:filter(...)`"),
    ("select", "write `:map(...)`"),
    ("collect", "write `:toList()`"),
    ("sorted", "write `:sortBy(fn(x) => x)`"),
    ("filterMap", "write `:map(...)` after `:filter(...)`, or `:flatMap(...)` with a list of none or one"),
];

fn look_up(all: &[(&str, &str)], name: &str) -> Option<String> {
    all.iter().find(|(n, _)| *n == name).map(|(_, help)| help.to_string())
}

/// How many letters to add, drop, change or swap to get from `a` to `b`.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut rows = vec![(0..=b.len()).collect::<Vec<usize>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let same = usize::from(a[i - 1] != b[j - 1]);
            let mut n = (rows[i - 1][j - 1] + same).min(rows[i - 1][j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                n = n.min(rows[i - 2][j - 2] + 1);
            }
            row.push(n);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

/// The name that was probably meant, if one is close enough.
pub(crate) fn closest<'n>(name: &str, all: impl IntoIterator<Item = &'n String>) -> Option<&'n String> {
    let plain = |s: &str| s.replace('_', "").to_lowercase();
    let far = |n: &&String| if plain(n) == plain(name) { 0 } else { distance(name, n) };
    // Short names are all alike.
    let limit = match name.chars().count() {
        0..=2 => 0,
        3..=5 => 1,
        _ => 2,
    };
    let near = |n: &&String| n.len().abs_diff(name.len()) <= limit + 1;
    all.into_iter().filter(near).filter(|n| *n != name && far(n) <= limit).min_by_key(|n| (far(n), (*n).clone()))
}

impl Checker<'_> {
    fn importable(&self, name: &str, wanted: impl Fn(&ModuleInfo) -> bool) -> Option<String> {
        let methods = ["luajoon.list", "luajoon.iterator"];
        let own = |m: &str| m == "_G" || m == self.module || AMBIENT.contains(&m) || methods.contains(&m);
        let mut from: Vec<&String> =
            self.modules.iter().filter(|(m, i)| !own(m) && wanted(i)).map(|(m, _)| m).collect();
        from.sort();
        let all: Vec<String> = from.iter().map(|m| format!("`import {{ {name} }} from \"{m}\"`")).collect();
        (!all.is_empty()).then(|| format!("add {}", all.join(" or ")))
    }

    /// For a variable or function that doesn't exist.
    pub(super) fn hint_name(&self, name: &str) -> Option<String> {
        let close = || {
            let globals = self.modules.get("_G").into_iter().flat_map(|g| g.values.keys());
            closest(name, self.scopes.iter().flat_map(|s| s.keys()).chain(globals).chain(self.types.keys()))
        };
        self.importable(name, |m| m.values.contains_key(name) || m.types.contains_key(name))
            .or_else(|| look_up(NAMES, name))
            .or_else(|| {
                let known = self.modules.get("luajoon.list").is_some_and(|m| m.values.contains_key(name));
                known.then(|| format!("it is a method of lists and iterators, as in `list:{name}(...)`"))
            })
            .or_else(|| close().map(|n| format!("did you mean `{n}`?")))
    }

    /// For a type, error or service that doesn't exist.
    pub(super) fn hint_type(&self, name: &str) -> Option<String> {
        self.importable(name, |m| m.types.contains_key(name))
            .or_else(|| look_up(TYPES, name))
            .or_else(|| closest(name, self.types.keys()).map(|n| format!("did you mean `{n}`?")))
    }

    /// For something that `names` lacks. A short list is shown whole.
    pub(super) fn hint_member<'n>(&self, name: &str, names: impl Iterator<Item = &'n String>) -> Option<String> {
        let mut all: Vec<&String> = names.collect();
        all.sort();
        if let Some(n) = closest(name, all.iter().copied()) {
            return Some(format!("did you mean `{n}`?"));
        }
        let shown: Vec<String> = all.iter().map(|n| format!("`{n}`")).collect();
        (1..=12).contains(&all.len()).then(|| format!("it has {}", shown.join(", ")))
    }

    pub(super) fn hint_field(&self, name: &str, of: &Ty) -> Option<String> {
        if let Ty::Array(_) = of.readable() {
            let method = self.modules.get("luajoon.list").is_some_and(|m| m.values.contains_key(name));
            return self
                .hint_list(name)
                .or_else(|| method.then(|| format!("call it with a colon, as in `list:{name}(...)`")))
                .or_else(|| Some("a list has no fields; read it with `list[1]` or `ipairs`".into()));
        }
        let (fields, methods) = (self.fields_of(of), self.methods_of(of));
        // Nothing can be done with a field that has no values, such as `opaque`.
        let useful = fields.iter().filter(|(_, t)| *t != Ty::Never);
        self.hint_member(name, useful.map(|(n, _)| n).chain(methods.iter().map(|(n, _)| n)))
    }

    pub(super) fn hint_list(&self, name: &str) -> Option<String> {
        let own = (name == "toList").then(|| "it is a list already".to_string());
        own.or_else(|| look_up(LIST, name)).or_else(|| look_up(EACH, name))
    }

    pub(super) fn hint_iterator(&self, name: &str) -> Option<String> {
        let own = (name == "iter").then(|| "it is an iterator already".to_string());
        let list =
            || look_up(LIST, name).map(|_| format!("make a list first: `:toList()` gives one, which `{name}` needs"));
        own.or_else(|| look_up(EACH, name)).or_else(list)
    }

    /// For something that a module lacks.
    pub(super) fn hint_in_module(&self, name: &str, module: &str) -> Option<String> {
        let info = self.modules.get(module)?;
        let close = closest(name, info.values.keys().chain(info.types.keys()));
        close.map(|n| format!("did you mean `{n}`?")).or_else(|| {
            let known = module.starts_with("luajoon.") || AMBIENT.contains(&module);
            known.then(|| format!("`luajoon doc {module}` lists what it has"))
        })
    }

    /// Report an error with a hint, if there is one.
    pub(super) fn error_hint(&mut self, span: Span, msg: impl Into<String>, hint: Option<String>) {
        let d = Diag::new(span, msg);
        self.report(match hint {
            Some(h) => d.note(h),
            None => d,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::closest;

    #[test]
    fn finds_close_names() {
        let all: Vec<String> = ["insert", "remove", "readFile", "id", "is"].map(String::from).to_vec();
        for (name, expected) in [
            ("isnert", Some("insert")),
            ("read_file", Some("readFile")),
            ("READFILE", Some("readFile")),
            ("remov", Some("remove")),
            ("ie", None),
            ("push", None),
        ] {
            assert_eq!(closest(name, &all).map(String::as_str), expected, "{name}");
        }
    }
}
