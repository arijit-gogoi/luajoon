//! The LuaJoon compiler. [`project::compile`] is the way in.

mod ast;
mod check;
mod diag;
mod emit;
mod lexer;
mod parser;
pub mod project;
mod scan;
mod types;
