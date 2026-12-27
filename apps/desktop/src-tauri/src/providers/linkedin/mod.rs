//! LinkedIn Learning provider.
//!
//! The crate-root re-exports in `lib.rs` are a temporary compatibility facade.
//! New code should use this module's owned paths or shared workflow ports.

pub mod artifact_downloader;
pub mod auth;
pub mod browser_cookies;
pub(crate) mod commands;
pub mod course;
pub mod download_orchestrator;
pub mod executor;
pub mod exercise_archive;
pub(crate) mod expansion;
pub(crate) mod folder_import;
pub(crate) mod learning_url;
pub mod live_clients;
pub(crate) mod media_protocol;
pub(crate) mod path_library;
pub(crate) mod placement;
pub mod projection;
pub mod quality;
pub mod quiz_hints;
pub mod token_store;
