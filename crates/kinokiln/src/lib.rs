//! Kinokiln: a local generative media studio driven by the AI you choose.
//!
//! One binary, three roles:
//! - `kinokiln serve`: the daemon (HTTP API, job queue, worker supervisor, library, gallery).
//! - `kinokiln mcp`: the stdio MCP server that AI apps launch; a thin proxy to the daemon.
//! - CLI helpers (`status`, `stop`, `doctor`, `smoke`).
//!
//! Model inference runs in Python worker processes (see `engines/`), one per loaded engine.

pub mod agents;
pub mod audio;
pub mod cli;
pub mod client;
pub mod config;
pub mod daemon;
pub mod edit;
pub mod engines;
pub mod library;
pub mod mcp;
pub mod media;
pub mod models;
pub mod motion;
pub mod paths;
pub mod plan;
pub mod presets;
pub mod setup;
pub mod store;
pub mod sysmem;
pub mod util;
pub mod video;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Version plus a per-build id; used to detect a daemon left running from an older build.
pub const BUILD: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("KINOKILN_BUILD_ID"));
