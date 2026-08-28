//! RuneScript language server.
//!
//! The binary in `main.rs` is a thin shell around this library so that the
//! modules below form a real, testable public API rather than a pile of
//! `dead_code`-suppressed internals.

pub mod backend;
pub mod cache;
pub mod config;
pub mod features;
pub mod filetype;
pub mod gating;
pub mod grammars;
pub mod maps;
pub mod matching;
pub mod scan;
pub mod text;
pub mod tokenizer;
pub mod types;

/// The name this server reports in `InitializeResult.serverInfo`.
pub const SERVER_NAME: &str = "runescript-language-server";

/// The version this server reports in `InitializeResult.serverInfo`.
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
