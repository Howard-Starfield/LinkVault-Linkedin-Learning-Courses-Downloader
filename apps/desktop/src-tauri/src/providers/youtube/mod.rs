//! YouTube provider adapter.
//!
//! URL interpretation, immutable scan plans, helper argument construction,
//! transcript normalization and artifact verification live here. Durable run
//! persistence uses `crate::workflow::WorkflowRuntime`. Process containment
//! uses `crate::app::managed_process`.

pub mod commands;
mod download_progress;
mod error;
mod executor;
mod helper;
pub(crate) mod kernel;
pub(crate) mod live;
pub mod manifest_contract;
pub mod media_protocol;
pub mod media_verifier;
pub mod models;
pub mod playback;
pub(crate) mod resume;
mod scan;
#[cfg(test)]
mod tests;
pub(crate) mod transcript_inspection;
pub mod transcript_normalizer;

#[cfg(test)]
pub(crate) fn web_test_video(db: &rusqlite::Connection) -> tempfile::TempDir {
    let fixture = tests::published_fixture();
    if let Some(clip) = std::env::var_os("LIBRARY_TEST_CLIP") {
        use manifest_contract::ManifestArtifactKind;
        let size = std::fs::copy(clip, fixture.item_dir.join("media.mp4")).unwrap();
        let captions = std::fs::metadata(fixture.item_dir.join("video.en.vtt"))
            .unwrap()
            .len();
        let manifest = tests::manifest_for(
            &fixture.item,
            vec![
                tests::artifact(ManifestArtifactKind::Media, "media.mp4", size),
                tests::artifact(ManifestArtifactKind::Vtt, "video.en.vtt", captions),
            ],
        );
        tests::write_manifest(&fixture.item_dir, &manifest);
    }
    tests::insert_run(
        db,
        tests::RUN,
        "youtube_download",
        &fixture.root,
        vec![fixture.item],
    );
    fixture.dir
}
