//! The order in which to infer module-level definitions.

use std::collections::HashMap;

use super::top_names;
use crate::ast::TopStat;
use crate::scan::Scan;

/// Group definitions that refer to each other, with every group after the ones
/// it depends on (Tarjan's algorithm).
pub fn groups(stats: &[TopStat]) -> Vec<Vec<usize>> {
    let mut defined = HashMap::new();
    for (i, top) in stats.iter().enumerate() {
        for name in top_names(&top.stat) {
            defined.insert(name.s.as_str(), i);
        }
    }
    let edges: Vec<Vec<usize>> = stats
        .iter()
        .map(|top| {
            // The functions of records say what they return, so they don't matter here.
            let mut to: Vec<usize> =
                Scan::stat(&top.stat).names.iter().filter_map(|n| defined.get(n.as_str()).copied()).collect();
            to.sort_unstable();
            to.dedup();
            to
        })
        .collect();
    let n = stats.len();
    let mut t = Tarjan { edges, index: vec![None; n], low: vec![0; n], on_stack: vec![false; n], ..Tarjan::default() };
    for i in 0..n {
        if t.index[i].is_none() {
            t.visit(i);
        }
    }
    t.out
}

#[derive(Default)]
struct Tarjan {
    edges: Vec<Vec<usize>>,
    index: Vec<Option<usize>>,
    low: Vec<usize>,
    on_stack: Vec<bool>,
    stack: Vec<usize>,
    next: usize,
    out: Vec<Vec<usize>>,
}

impl Tarjan {
    fn visit(&mut self, v: usize) {
        self.index[v] = Some(self.next);
        self.low[v] = self.next;
        self.next += 1;
        self.stack.push(v);
        self.on_stack[v] = true;
        for i in 0..self.edges[v].len() {
            let w = self.edges[v][i];
            match self.index[w] {
                None => {
                    self.visit(w);
                    self.low[v] = self.low[v].min(self.low[w]);
                }
                Some(at) if self.on_stack[w] => self.low[v] = self.low[v].min(at),
                Some(_) => {}
            }
        }
        if Some(self.low[v]) == self.index[v] {
            let at = self.stack.iter().rposition(|x| *x == v).expect("on the stack");
            let mut group = self.stack.split_off(at);
            group.iter().for_each(|w| self.on_stack[*w] = false);
            group.sort_unstable();
            self.out.push(group);
        }
    }
}
