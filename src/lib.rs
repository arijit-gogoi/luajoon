//! The LuaJoon compiler. [`project::compile`] is the way in, and [`lsp::run`]
//! for editors.

mod ast;
mod check;
mod css;
mod diag;
mod emit;
mod html;
mod json;
mod lexer;
pub mod lsp;
mod openapi;
mod parser;
pub mod project;
mod sandbox;
mod scan;
mod sql;
mod types;
