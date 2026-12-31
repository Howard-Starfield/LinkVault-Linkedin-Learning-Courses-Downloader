//! Newspaper provider adapter.
//!
//! Reader and catalog projections remain provider-owned. Generic execution,
//! retry, cancellation, and scheduling move to `crate::workflow` in later
//! migration phases.

mod archive_service;
mod batch_service;
pub mod catalog;
mod catalog_service;
pub mod client;
pub mod clipping_assets;
pub mod clipping_crop;
pub mod clipping_draft_models;
pub mod clipping_draft_repository;
pub mod clipping_draft_service;
pub mod clipping_models;
pub mod clipping_note_mirror;
pub mod clipping_recovery;
pub mod clipping_repository;
pub mod clipping_roots;
pub mod clipping_service;
pub mod clipping_startup;
pub mod commands;
pub mod downloader;
pub mod executor;
mod job_repository;
mod job_service;
mod library_events;
mod library_recovery;
mod library_service;
pub mod manifest;
pub mod media_protocol;
pub mod models;
mod naming;
mod optimization_service;
mod optimization_tasks;
pub mod optimizer;
mod overview_service;
mod page_metadata;
pub mod projection;
mod queue_service;
pub(crate) mod reader_service;
mod resource_governor;
mod schedule_service;
mod state;
pub mod supervisor;
pub mod storage;
pub mod thumbnails;

#[cfg(test)]
mod tests;
