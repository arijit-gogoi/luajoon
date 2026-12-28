//! The LuaJoon compiler. [`project::compile`] is the way in, and [`lsp::run`]
//! for editors.

mod ast;
#[cfg(feature = "serve")]
pub mod attach;
pub mod bench;
mod browser;
mod check;
mod css;
mod datastar;
mod describe;
#[cfg(feature = "serve")]
pub mod dev;
mod diag;
pub mod doc;
mod emit;
mod graph;
mod html;
pub mod impact;
mod json;
pub mod layout;
mod lexer;
mod loops;
pub mod lsp;
pub mod migrate;
mod native;
pub mod new;
mod openapi;
mod parser;
mod prefetch;
pub mod project;
pub mod run;
mod sandbox;
mod scan;
#[cfg(feature = "serve")]
pub mod serve;
mod sql;
mod types;
