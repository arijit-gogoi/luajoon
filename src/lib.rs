//! The LuaJoon compiler. [`project::compile`] is the way in, and [`lsp::run`]
//! for editors.

mod ast;
mod check;
mod diag;
mod emit;
mod json;
mod lexer;
pub mod lsp;
mod parser;
pub mod project;
mod scan;
mod sql;
mod types;
