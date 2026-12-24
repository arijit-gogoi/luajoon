//! The LuaJoon compiler. [`project::compile`] is the way in, and [`lsp::run`]
//! for editors.

mod ast;
pub mod bench;
mod check;
mod css;
mod datastar;
mod diag;
pub mod doc;
mod emit;
mod graph;
mod html;
pub mod impact;
mod json;
mod lexer;
pub mod lsp;
mod openapi;
mod parser;
pub mod project;
pub mod run;
mod sandbox;
mod scan;
mod sql;
mod types;
