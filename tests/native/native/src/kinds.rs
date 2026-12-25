use std::collections::{BTreeMap, HashMap};

/// Where something is.
#[derive(Clone)]
pub struct Point {
    pub x: f64,
    pub y: f32,
    pub label: Option<String>,
}

pub struct Tree {
    pub name: String,
    pub children: Vec<Tree>,
}

pub struct Empty {
    pub why: String,
}

pub enum ParseError {
    Missing,
    Bad { line: u32, text: String },
}

pub fn numbers(a: i8, b: u64, c: usize, end: f32) -> i64 {
    a as i64 + b as i64 + c as i64 + end as i64
}

pub fn shout(text: &str, twice: bool) -> String {
    let once = text.to_uppercase();
    if twice {
        once.repeat(2)
    } else {
        once
    }
}

/// Texts in Lua can hold any bytes.
pub fn reversed(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().rev().copied().collect()
}

pub fn first_word(text: Option<&str>) -> Option<&'static str> {
    text.map(|t| if t.starts_with('a') { "a..." } else { "" })
}

pub fn sorted(mut list: Vec<String>) -> Vec<String> {
    list.sort();
    list
}

pub fn total(lists: &[Vec<f64>]) -> f64 {
    lists.iter().flatten().sum()
}

pub fn count(words: &[String]) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    for w in words {
        *out.entry(w.clone()).or_default() += 1;
    }
    out
}

pub fn largest(all: &HashMap<String, f64>) -> f64 {
    all.values().copied().fold(0.0, f64::max)
}

pub fn moved(p: &Point, by: f64) -> Point {
    Point { x: p.x + by, ..p.clone() }
}

pub fn depth(tree: Tree) -> u32 {
    1 + tree.children.into_iter().map(depth).max().unwrap_or(0)
}

pub fn wrapped(tree: Tree) -> Tree {
    Tree { name: format!("{}!", tree.name), children: vec![tree] }
}

pub fn head(list: Vec<f64>) -> Result<f64, Empty> {
    list.first().copied().ok_or(Empty { why: "nothing in it".into() })
}

pub fn check(text: &str) -> Result<(), ParseError> {
    match text {
        "" => Err(ParseError::Missing),
        "x" => Err(ParseError::Bad { line: 7, text: text.into() }),
        _ => Ok(()),
    }
}

pub fn huge() -> u64 {
    u64::MAX
}

pub fn panics(list: Vec<f64>) -> f64 {
    list[3]
}

pub fn nothing() {}

pub fn generic<T: Clone>(t: T) -> T {
    t
}

pub async fn waits() {}

pub fn pair() -> (f64, f64) {
    (1.0, 2.0)
}
