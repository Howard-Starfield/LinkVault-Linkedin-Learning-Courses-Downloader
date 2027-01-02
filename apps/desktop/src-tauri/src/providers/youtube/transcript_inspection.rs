//! Bounded transcript metadata inspection for one YouTube occurrence.
//!
//! The helper is asked for the two caption fields only (never the whole info
//! dict, whose `formats` grow with duration), and returns provider metadata
//! that may contain signed subtitle URLs.  This module intentionally projects that response to language,
//! source, display metadata, and extension names only.  URLs, format IDs,
//! and every other provider-private field remain outside the plan and IPC
//! contracts.

use crate::app::managed_process::{
    run, DiscoveryOperation, ManagedProcessContext, ManagedProcessOutput,
};
use crate::providers::youtube::error::{YouTubeError, YouTubeInternalError};
use crate::providers::youtube::helper::{invocation, output_error, MAX_DISCOVERY_STDOUT_BYTES};
use crate::providers::youtube::models::{
    PlannedYouTubeTranscriptInspection, YouTubeTranscriptInspectionContext,
    YouTubeTranscriptSource, YouTubeTranscriptTrack,
};
use crate::providers::youtube::scan::PlannedYouTubeItem;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;

/// Maximum number of language tracks retained for one occurrence.
///
/// YouTube offers about 160 automatic languages and a talk can add 100+
/// uploader ones, so the combined count (before same-language tracks merge)
/// can pass the former 256.  512 leaves roughly 2x headroom while staying
/// bounded: 512 tracks of at most 32 short format names is a few hundred KiB.
pub const MAX_TRANSCRIPT_TRACKS: usize = 512;
/// Largest inspection output accepted, equal to the scan's own limit: a video can carry 180+
/// automatic languages with 147 signed-URL format entries each (about 11 MB), and the scan
/// that already accepted such a video must not be contradicted by its inspection.
pub const MAX_INSPECTION_OUTPUT_BYTES: usize = MAX_DISCOVERY_STDOUT_BYTES;
/// Maximum number of extension names retained for one language/source track.
pub const MAX_TRANSCRIPT_FORMATS_PER_TRACK: usize = 32;
/// Maximum bytes accepted for one normalized language tag.
pub const MAX_TRANSCRIPT_LANGUAGE_BYTES: usize = 32;
/// Maximum bytes retained from a provider display-language label.
pub const MAX_TRANSCRIPT_DISPLAY_LANGUAGE_BYTES: usize = 256;
const MAX_FORMAT_BYTES: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TranscriptInspectionResult {
    pub occurrence_id: String,
    pub video_id: String,
    pub tracks: Vec<YouTubeTranscriptTrack>,
}

/// Inspect one already-planned occurrence through the workflow-owned helper
/// boundary.  The source URL comes only from the immutable scan plan; callers
/// cannot supply an arbitrary URL here.
pub(crate) fn inspect_transcripts(
    item: &PlannedYouTubeItem,
    operation: &DiscoveryOperation,
) -> Result<TranscriptInspectionResult, YouTubeInternalError> {
    if operation.cancellation_requested() {
        return Err(YouTubeError::inspection_cancelled().into());
    }
    let output = run(
        invocation(inspection_args(item), MAX_INSPECTION_OUTPUT_BYTES),
        ManagedProcessContext::Discovery(operation),
    )
    .map_err(YouTubeInternalError::from_helper_run)?;
    ensure_inspection_output(operation, &output)?;
    // Helpers overlap their network waits, but only one large discovery JSON
    // tree is materialized at a time. Never guard helper I/O or the plan cache.
    static PARSER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _parse = PARSER.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if operation.cancellation_requested() {
        return Err(YouTubeError::inspection_cancelled().into());
    }
    let tracks = parse_transcript_tracks(&item.public.occurrence_id, &output.stdout)?;
    Ok(TranscriptInspectionResult {
        occurrence_id: item.public.occurrence_id.clone(),
        video_id: item.public.video_id.clone(),
        tracks,
    })
}

/// Convert an inspection result into the plan-owned context used by later
/// commands.  The context binds the tracks to both the immutable source
/// snapshot and the normalized item metadata.
pub(crate) fn into_plan_inspection(
    result: TranscriptInspectionResult,
    source_snapshot_digest: &str,
    metadata_digest: &str,
) -> PlannedYouTubeTranscriptInspection {
    PlannedYouTubeTranscriptInspection {
        context: YouTubeTranscriptInspectionContext {
            source_snapshot_digest: source_snapshot_digest.to_string(),
            occurrence_id: result.occurrence_id,
            video_id: result.video_id,
            metadata_digest: metadata_digest.to_string(),
        },
        tracks: result.tracks,
    }
}

fn ensure_inspection_output(
    operation: &DiscoveryOperation,
    output: &ManagedProcessOutput,
) -> Result<(), YouTubeInternalError> {
    if operation.cancellation_requested() || output.cancelled {
        return Err(YouTubeError::inspection_cancelled().into());
    }
    if output.timed_out {
        return Err(YouTubeInternalError::Helper(
            "transcript inspection timed out".to_string(),
        ));
    }
    if output.stdout_truncated || output.stdout.len() > MAX_INSPECTION_OUTPUT_BYTES {
        return Err(YouTubeInternalError::Helper(
            "transcript inspection output exceeded the safety limit".to_string(),
        ));
    }
    if !output.status.success() {
        return Err(YouTubeInternalError::Helper(output_error(output)));
    }
    Ok(())
}

/// yt-dlp field selection: print just the caption fields as one JSON object.
/// `--print` implies simulate and quiet; errors still reach stderr and a
/// non-zero exit.  The parser reads only these two fields.
const INSPECTION_PRINT_TEMPLATE: &str = "%(.{subtitles,automatic_captions})j";

fn inspection_args(item: &PlannedYouTubeItem) -> Vec<String> {
    vec![
        "--ignore-config".to_string(),
        "--no-plugin-dirs".to_string(),
        "--no-update".to_string(),
        "--no-warnings".to_string(),
        "--skip-download".to_string(),
        "--no-playlist".to_string(),
        "--print".to_string(),
        INSPECTION_PRINT_TEMPLATE.to_string(),
        item.source_url.clone(),
    ]
}

/// Parse one complete inspection result: the field-selected object printed by
/// [`inspection_args`], or any larger yt-dlp info dict that carries the same
/// two fields.  The parser accepts no JSON lines after the root object and does
/// not retain any signed subtitle URL.
pub(crate) fn parse_transcript_tracks(
    occurrence_id: &str,
    stdout: &str,
) -> Result<Vec<YouTubeTranscriptTrack>, YouTubeInternalError> {
    ensure_occurrence_identity(occurrence_id)?;
    if stdout.len() > MAX_INSPECTION_OUTPUT_BYTES {
        return Err(YouTubeInternalError::Helper(
            "transcript inspection output exceeded the safety limit".to_string(),
        ));
    }
    let value: Value = serde_json::from_str(stdout).map_err(|_| {
        YouTubeInternalError::Helper(
            "yt-dlp returned malformed transcript inspection output".to_string(),
        )
    })?;
    tracks_from_metadata(occurrence_id, &value)
}

/// Project an already-parsed yt-dlp metadata object to transcript tracks.
/// This is the single parser behind both the dedicated inspection run
/// ([`parse_transcript_tracks`]) and the scan-time shortcut
/// ([`tracks_from_scan_metadata`]), so the two can never disagree.
pub(crate) fn tracks_from_metadata(
    occurrence_id: &str,
    value: &Value,
) -> Result<Vec<YouTubeTranscriptTrack>, YouTubeInternalError> {
    ensure_occurrence_identity(occurrence_id)?;
    let object = value.as_object().ok_or_else(|| {
        YouTubeInternalError::Helper(
            "yt-dlp transcript inspection result was not an object".to_string(),
        )
    })?;

    let mut tracks = Vec::new();
    append_source_tracks(
        occurrence_id,
        object,
        CAPTION_FIELDS[0],
        YouTubeTranscriptSource::Uploader,
        &mut tracks,
    )?;
    append_source_tracks(
        occurrence_id,
        object,
        CAPTION_FIELDS[1],
        YouTubeTranscriptSource::Automatic,
        &mut tracks,
    )?;
    deduplicate_tracks(occurrence_id, &mut tracks);
    if tracks.len() > MAX_TRANSCRIPT_TRACKS {
        // More languages than the cap: drop the least useful instead of failing the video.
        // Order of survival: uploader tracks, English automatic, the original-language automatic
        // track, everything else.  (A stable sort keeps the usual order within each class.)
        tracks.sort_by(track_order);
        tracks.sort_by_key(track_priority);
        tracks.truncate(MAX_TRANSCRIPT_TRACKS);
    }
    tracks.sort_by(track_order);
    Ok(tracks)
}

fn ensure_occurrence_identity(occurrence_id: &str) -> Result<(), YouTubeInternalError> {
    if occurrence_id.trim().is_empty() {
        return Err(YouTubeInternalError::InvalidRequest(
            "transcript occurrence identity is empty".to_string(),
        ));
    }
    Ok(())
}

/// Derive an occurrence's tracks from the metadata object of a scan.
///
/// Only a video-mode scan (`--dump-single-json --no-playlist`) carries the
/// caption fields; flat playlist entries carry none, so the caller must not use
/// this for them.  The scan output as a whole may be far larger than an
/// inspection result (`formats` grows with duration), and that is irrelevant
/// here: a dedicated run prints only the caption fields, so the same
/// inspection limit applies to the size those fields would print.  Returns
/// `None` when those exceed it or the caption metadata is malformed, which
/// leaves the occurrence to the lazy per-item inspection fallback and its
/// original error reporting.
pub(crate) fn tracks_from_scan_metadata(
    occurrence_id: &str,
    metadata: &Value,
) -> Option<Vec<YouTubeTranscriptTrack>> {
    tracks_from_scan_metadata_within(occurrence_id, metadata, MAX_INSPECTION_OUTPUT_BYTES)
}

fn tracks_from_scan_metadata_within(
    occurrence_id: &str,
    metadata: &Value,
    limit: usize,
) -> Option<Vec<YouTubeTranscriptTrack>> {
    let object = metadata.as_object()?;
    if yt_dlp_printed_len(object) > limit {
        return None;
    }
    tracks_from_metadata(occurrence_id, metadata).ok()
}

/// Bytes a field-selected run would print for these captions: the two fields as one JSON
/// object in Python's `json.dumps` style (`", "` and `": "` separators, every non-ASCII
/// character escaped) plus the newline `--print` appends.  Measuring the printed form, which is
/// larger than compact JSON, keeps the scan-side limit from being laxer than the inspection run's.
fn yt_dlp_printed_len(object: &Map<String, Value>) -> usize {
    #[derive(serde::Serialize)]
    struct PrintedFields<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        subtitles: Option<&'a Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        automatic_captions: Option<&'a Value>,
    }
    let fields = PrintedFields {
        subtitles: object.get(CAPTION_FIELDS[0]),
        automatic_captions: object.get(CAPTION_FIELDS[1]),
    };
    let mut serializer =
        serde_json::Serializer::with_formatter(ByteCounter(0), PythonJsonFormat);
    match serde::Serialize::serialize(&fields, &mut serializer) {
        Ok(()) => serializer.into_inner().0.saturating_add(1),
        Err(_) => usize::MAX,
    }
}

struct ByteCounter(usize);

impl std::io::Write for ByteCounter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(data.len());
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Python's default `json.dumps` layout (`ensure_ascii=True`), which yt-dlp's `j` conversion uses.
struct PythonJsonFormat;

impl serde_json::ser::Formatter for PythonJsonFormat {
    fn begin_array_value<W: ?Sized + std::io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W: ?Sized + std::io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_value<W: ?Sized + std::io::Write>(
        &mut self,
        writer: &mut W,
    ) -> std::io::Result<()> {
        writer.write_all(b": ")
    }

    fn write_string_fragment<W: ?Sized + std::io::Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> std::io::Result<()> {
        if fragment.is_ascii() {
            return writer.write_all(fragment.as_bytes());
        }
        let mut units = [0u16; 2];
        for character in fragment.chars() {
            if character.is_ascii() {
                writer.write_all(&[character as u8])?;
            } else {
                for unit in character.encode_utf16(&mut units) {
                    write!(writer, "\\u{unit:04x}")?;
                }
            }
        }
        Ok(())
    }
}

/// The only metadata fields transcript inspection reads.
const CAPTION_FIELDS: [&str; 2] = ["subtitles", "automatic_captions"];

/// Answer an inspection from the plan's stored data when it is bound to this
/// exact snapshot and item metadata, so no helper process is needed.
pub(crate) fn stored_inspection(
    item: &PlannedYouTubeItem,
    source_snapshot_digest: &str,
) -> Option<TranscriptInspectionResult> {
    let stored = item.transcript_inspection.as_ref()?;
    let context = &stored.context;
    if context.source_snapshot_digest != source_snapshot_digest
        || context.occurrence_id != item.public.occurrence_id
        || context.video_id != item.public.video_id
        || context.metadata_digest != item.public.metadata_digest
    {
        return None;
    }
    Some(TranscriptInspectionResult {
        occurrence_id: context.occurrence_id.clone(),
        video_id: context.video_id.clone(),
        tracks: stored.tracks.clone(),
    })
}

fn deduplicate_tracks(occurrence_id: &str, tracks: &mut Vec<YouTubeTranscriptTrack>) {
    tracks.sort_by(|left, right| {
        source_rank(&left.source)
            .cmp(&source_rank(&right.source))
            .then_with(|| left.language_tag.cmp(&right.language_tag))
            .then_with(|| left.track_key.cmp(&right.track_key))
    });
    let mut deduplicated: Vec<YouTubeTranscriptTrack> = Vec::with_capacity(tracks.len());
    for mut track in tracks.drain(..) {
        if let Some(existing) = deduplicated.iter_mut().find(|candidate| {
            candidate.language_tag == track.language_tag && candidate.source == track.source
        }) {
            existing.formats.append(&mut track.formats);
            existing.formats.sort();
            existing.formats.dedup();
            limit_formats(&mut existing.formats);
            if track.display_language < existing.display_language {
                existing.display_language = track.display_language;
            }
            existing.is_likely_translated |= track.is_likely_translated;
        } else {
            deduplicated.push(track);
        }
    }
    for track in &mut deduplicated {
        track.track_key = opaque_track_key(
            occurrence_id,
            &track.language_tag,
            &track.source,
            &track.formats,
        );
    }
    *tracks = deduplicated;
}

fn append_source_tracks(
    occurrence_id: &str,
    root: &Map<String, Value>,
    field: &str,
    source: YouTubeTranscriptSource,
    tracks: &mut Vec<YouTubeTranscriptTrack>,
) -> Result<(), YouTubeInternalError> {
    let Some(value) = root.get(field) else {
        return Ok(());
    };
    if value.is_null() {
        return Ok(());
    }
    let languages = value.as_object().ok_or_else(|| {
        YouTubeInternalError::Helper(format!("yt-dlp {field} metadata was malformed"))
    })?;
    for (raw_language, formats) in languages {
        if tracks.len() >= MAX_LANGUAGES_EXAMINED {
            break;
        }
        if is_live_chat(raw_language) {
            continue;
        }
        let Some(language_tag) = normalize_language_tag(raw_language) else {
            continue;
        };
        let format_entries = formats.as_array().ok_or_else(|| {
            YouTubeInternalError::Helper(format!("yt-dlp {field} track metadata was malformed"))
        })?;
        // The entry count is not limited: yt-dlp repeats each extension once per source group
        // (147 entries for 7 extensions), and only the distinct extension names are kept.
        let mut format_names = Vec::new();
        let mut display_names = Vec::new();
        for entry in format_entries {
            let format = entry.as_object().ok_or_else(|| {
                YouTubeInternalError::Helper(format!(
                    "yt-dlp {field} format metadata was malformed"
                ))
            })?;
            if let Some(ext) = format.get("ext").and_then(Value::as_str) {
                if let Some(normalized) = normalize_format(ext) {
                    if !format_names.contains(&normalized) {
                        format_names.push(normalized);
                    }
                }
            }
            for key in ["name", "language_name"] {
                if let Some(name) = format.get(key).and_then(Value::as_str) {
                    if let Some(display) = normalize_display_language(name) {
                        if !display_names.contains(&display) {
                            display_names.push(display);
                        }
                    }
                }
            }
        }
        if format_names.is_empty() {
            continue;
        }
        limit_formats(&mut format_names);
        display_names.sort();
        let display_language = display_names
            .into_iter()
            .next()
            .unwrap_or_else(|| default_display_language(&language_tag));
        let is_likely_translated = likely_translated(raw_language, &display_language);
        let track_key = opaque_track_key(occurrence_id, &language_tag, &source, &format_names);
        tracks.push(YouTubeTranscriptTrack {
            track_key,
            language_tag,
            display_language,
            source: source.clone(),
            is_likely_translated,
            formats: format_names,
        });
    }
    Ok(())
}

fn is_english(tag: &str) -> bool {
    let tag = tag.to_ascii_lowercase();
    tag == "en" || tag.starts_with("en-")
}

/// Lower survives longer when there are too many tracks.
fn track_priority(track: &YouTubeTranscriptTrack) -> u8 {
    if matches!(track.source, YouTubeTranscriptSource::Uploader) {
        0
    } else if is_english(&track.language_tag) {
        1
    } else if track.language_tag.to_ascii_lowercase().ends_with("-orig") {
        2
    } else {
        3
    }
}

/// Keeps at most the format cap of distinct extensions, preferring the known ones (vtt first,
/// the format the downloader requests).
fn limit_formats(format_names: &mut Vec<String>) {
    if format_names.len() > MAX_TRANSCRIPT_FORMATS_PER_TRACK {
        format_names.sort_by_key(|name| {
            KNOWN_FORMATS
                .iter()
                .position(|known| known == name)
                .unwrap_or(KNOWN_FORMATS.len())
        });
        format_names.truncate(MAX_TRANSCRIPT_FORMATS_PER_TRACK);
    }
    format_names.sort();
}

/// Hard ceiling on languages examined per field, only to bound work on hostile input; real videos
/// have a few hundred.  Priority truncation to `MAX_TRANSCRIPT_TRACKS` happens afterwards.
const MAX_LANGUAGES_EXAMINED: usize = 16_384;

/// Subtitle extensions yt-dlp is known to offer, most useful first.
const KNOWN_FORMATS: [&str; 7] = ["vtt", "srt", "ttml", "srv3", "srv2", "srv1", "json3"];

fn track_order(left: &YouTubeTranscriptTrack, right: &YouTubeTranscriptTrack) -> Ordering {
    source_rank(&left.source)
        .cmp(&source_rank(&right.source))
        .then_with(|| left.language_tag.cmp(&right.language_tag))
        .then_with(|| left.formats.cmp(&right.formats))
        .then_with(|| left.track_key.cmp(&right.track_key))
}

fn source_rank(source: &YouTubeTranscriptSource) -> u8 {
    match source {
        YouTubeTranscriptSource::Uploader => 0,
        YouTubeTranscriptSource::Automatic => 1,
    }
}

fn is_live_chat(language: &str) -> bool {
    language.trim().eq_ignore_ascii_case("live_chat")
}

fn normalize_language_tag(raw: &str) -> Option<String> {
    let value = raw.trim().replace('_', "-");
    if value.is_empty()
        || value.len() > MAX_TRANSCRIPT_LANGUAGE_BYTES
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-'))
        || value.starts_with('-')
        || value.ends_with('-')
    {
        return None;
    }
    let mut parts = value.split('-');
    let first = parts.next()?.to_ascii_lowercase();
    let mut normalized = first;
    for part in parts {
        if part.is_empty() {
            return None;
        }
        let normalized_part =
            if part.eq_ignore_ascii_case("orig") {
                // yt-dlp marks the original-language automatic track "en-orig"; --sub-langs matches it
                // literally, so it must not be title-cased like a script subtag.
                "orig".to_string()
            } else if part.len() == 4 && part.bytes().all(|byte| byte.is_ascii_alphabetic()) {
                let mut chars = part.chars();
                let first = chars.next()?.to_ascii_uppercase();
                format!("{}{}", first, chars.as_str().to_ascii_lowercase())
            } else if (part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_alphabetic()))
                || (part.len() == 3 && part.bytes().all(|byte| byte.is_ascii_digit()))
            {
                part.to_ascii_uppercase()
            } else {
                part.to_ascii_lowercase()
            };
        normalized.push('-');
        normalized.push_str(&normalized_part);
    }
    Some(normalized)
}

fn normalize_format(raw: &str) -> Option<String> {
    let value = raw.trim().trim_start_matches('.').to_ascii_lowercase();
    if value.is_empty()
        || value.len() > MAX_FORMAT_BYTES
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        None
    } else {
        Some(value)
    }
}

fn normalize_display_language(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty()
        || value.len() > MAX_TRANSCRIPT_DISPLAY_LANGUAGE_BYTES
        || value.contains("://")
        || value.contains(':')
        || value.chars().any(char::is_control)
    {
        return None;
    }
    Some(value.to_string())
}

fn default_display_language(language_tag: &str) -> String {
    let base = language_tag.split('-').next().unwrap_or(language_tag);
    match base {
        "ar" => "Arabic",
        "de" => "German",
        "en" => "English",
        "es" => "Spanish",
        "fr" => "French",
        "hi" => "Hindi",
        "it" => "Italian",
        "ja" => "Japanese",
        "ko" => "Korean",
        "nl" => "Dutch",
        "pl" => "Polish",
        "pt" => "Portuguese",
        "ru" => "Russian",
        "tr" => "Turkish",
        "uk" => "Ukrainian",
        "vi" => "Vietnamese",
        "zh" => "Chinese",
        _ => language_tag,
    }
    .to_string()
}

fn likely_translated(language: &str, display: &str) -> bool {
    let value = format!("{} {}", language, display).to_ascii_lowercase();
    [
        "translated",
        "translation",
        "auto-translate",
        "auto_translate",
    ]
    .iter()
    .any(|marker| value.contains(marker))
}

fn opaque_track_key(
    occurrence_id: &str,
    language_tag: &str,
    source: &YouTubeTranscriptSource,
    formats: &[String],
) -> String {
    let source = match source {
        YouTubeTranscriptSource::Uploader => "uploader",
        YouTubeTranscriptSource::Automatic => "automatic",
    };
    let mut hasher = Sha256::new();
    hasher.update([1]);
    for value in [occurrence_id, language_tag, source] {
        hasher.update((value.len() as u64).to_be_bytes());
        hasher.update(value.as_bytes());
    }
    hasher.update((formats.len() as u64).to_be_bytes());
    for format in formats {
        hasher.update((format.len() as u64).to_be_bytes());
        hasher.update(format.as_bytes());
    }
    format!("track-{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OCCURRENCE: &str = "occurrence-123";

    #[test]
    fn parses_uploader_and_automatic_tracks_without_urls() {
        let payload = r#"{
            "subtitles": {
                "en": [{"ext":"vtt","url":"https://signed.example/uploader","name":"English"}],
                "fr": [{"ext":"srv3","url":"https://signed.example/french","name":"French"}]
            },
            "automatic_captions": {
                "en": [{"ext":"vtt","url":"https://signed.example/automatic","name":"English (auto-generated)"}]
            }
        }"#;
        let tracks = parse_transcript_tracks(OCCURRENCE, payload).unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].language_tag, "en");
        assert_eq!(tracks[0].source, YouTubeTranscriptSource::Uploader);
        assert_eq!(tracks[0].formats, vec!["vtt"]);
        assert_eq!(tracks[1].language_tag, "fr");
        assert_eq!(tracks[2].source, YouTubeTranscriptSource::Automatic);
        let serialized = serde_json::to_string(&tracks).unwrap();
        assert!(!serialized.contains("signed.example"));
        assert!(!serialized.contains("url"));
    }

    #[test]
    fn excludes_live_chat_and_keeps_stable_order_and_keys() {
        let first = r#"{
            "automatic_captions": {"live_chat":[{"ext":"vtt","url":"https://signed.example/chat"}],"es":[{"ext":"ttml","url":"https://signed.example/es"}]},
            "subtitles": {"en":[{"ext":"srv3","url":"https://signed.example/en"},{"ext":"vtt","url":"https://signed.example/en2"},{"ext":"vtt","url":"https://signed.example/en3"}]}
        }"#;
        let second = r#"{
            "subtitles": {"en":[{"ext":"vtt","url":"https://signed.example/en3"},{"ext":"srv3","url":"https://signed.example/en"}]},
            "automatic_captions": {"es":[{"ext":"ttml","url":"https://signed.example/es"}],"live_chat":[{"ext":"vtt","url":"https://signed.example/chat"}]}
        }"#;
        let left = parse_transcript_tracks(OCCURRENCE, first).unwrap();
        let right = parse_transcript_tracks(OCCURRENCE, second).unwrap();
        assert_eq!(left, right);
        assert_eq!(left.len(), 2);
        assert!(left.iter().all(|track| track.language_tag != "live_chat"));
        assert!(left[0].track_key.starts_with("track-"));
    }

    #[test]
    fn translated_marker_is_informational_only() {
        let payload = r#"{"automatic_captions":{"de-translated":[{"ext":"vtt","name":"German translated","url":"https://signed.example/de"}],"en":[{"ext":"vtt","name":"English (auto-generated)","url":"https://signed.example/en"}]}}"#;
        let tracks = parse_transcript_tracks(OCCURRENCE, payload).unwrap();
        assert_eq!(tracks.len(), 2);
        assert!(tracks[0].is_likely_translated);
        assert!(!tracks[1].is_likely_translated);
    }

    #[test]
    fn absent_or_null_caption_blocks_are_empty() {
        assert!(parse_transcript_tracks(OCCURRENCE, "{}")
            .unwrap()
            .is_empty());
        assert!(parse_transcript_tracks(
            OCCURRENCE,
            r#"{"subtitles":null,"automatic_captions":null}"#
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn malformed_and_oversized_metadata_are_rejected() {
        assert!(parse_transcript_tracks(OCCURRENCE, "not-json").is_err());
        assert!(parse_transcript_tracks(OCCURRENCE, r#"{"subtitles":[]}"#).is_err());
        assert!(
            parse_transcript_tracks(OCCURRENCE, &"x".repeat(MAX_INSPECTION_OUTPUT_BYTES + 1)).is_err()
        );
        assert!(parse_transcript_tracks(OCCURRENCE, r#"{} trailing"#).is_err());
    }

    #[test]
    fn duplicate_formats_are_collapsed_and_keys_bind_to_occurrence() {
        let payload = r#"{"subtitles":{"en":[{"ext":"vtt","url":"https://signed.example/a"},{"ext":"VTT","url":"https://signed.example/b"},{"ext":"srv3","url":"https://signed.example/c"}]}}"#;
        let one = parse_transcript_tracks("occurrence-one", payload).unwrap();
        let two = parse_transcript_tracks("occurrence-two", payload).unwrap();
        assert_eq!(one[0].formats, vec!["srv3", "vtt"]);
        assert_ne!(one[0].track_key, two[0].track_key);

        let aliases = r#"{"subtitles":{"en":[{"ext":"vtt"}],"EN":[{"ext":"srv3"}]}}"#;
        let merged = parse_transcript_tracks(OCCURRENCE, aliases).unwrap();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].formats, vec!["srv3", "vtt"]);
    }

    #[test]
    fn inspection_args_are_fixed_to_the_planned_source() {
        let item = PlannedYouTubeItem {
            public: crate::providers::youtube::models::YouTubeScanItem {
                occurrence_id: OCCURRENCE.to_string(),
                video_id: "video-123".to_string(),
                source_url: "https://www.youtube.com/watch?v=video-123".to_string(),
                title: "Title".to_string(),
                ordinal: 1,
                channel_name: None,
                channel_id: None,
                duration_seconds: None,
                thumbnail_available: false,
                availability: crate::providers::youtube::models::YouTubeAvailability::Unknown,
                metadata_digest: "metadata".to_string(),
            },
            source_url: "https://www.youtube.com/watch?v=video-123".to_string(),
            transcript_inspection: None,
        };
        let args = inspection_args(&item);
        assert!(args.contains(&"--no-playlist".to_string()));
        assert_eq!(
            args.last().map(String::as_str),
            Some(item.source_url.as_str())
        );
        assert!(!args.iter().any(|arg| arg.contains("url")));
        // Field selection: only the caption fields are requested, never the whole
        // info dict (formats, fragments, thumbnails...).
        assert!(!args.contains(&"--dump-single-json".to_string()));
        assert!(args.contains(&"--skip-download".to_string()));
        let print = args.iter().position(|arg| arg == "--print").unwrap();
        assert_eq!(args[print + 1], "%(.{subtitles,automatic_captions})j");
        assert_eq!(args[print + 1], INSPECTION_PRINT_TEMPLATE);
        assert!(!args
            .iter()
            .any(|arg| arg == "--write-auto-subs" || arg == "--write-subs"));
    }

    /// Output captured from yt-dlp 2026.08.19 with the exact field-selection template, trimmed
    /// to a few languages and with signed URLs shortened.  Python-style separators and the
    /// trailing newline are as printed.
    const FIELD_SELECTED_SAMPLE: &str = r#"{"subtitles": {"en": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "srv1", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "srv2", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "srv3", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "ttml", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "srt", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "vtt", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}], "de-DE": [{"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "German (Germany)", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "srv1", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "German (Germany)", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "srv2", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "German (Germany)", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "srv3", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "German (Germany)", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "ttml", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "German (Germany)", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "srt", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "German (Germany)", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "vtt", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "German (Germany)", "impersonate": true, "__yt_dlp_client": "visionos"}]}, "automatic_captions": {"en": [{"url": "https://manifest.googlevideo.com/api/manifest/hl...", "ext": "vtt", "protocol": "m3u8_native", "__yt_dlp_client": "visionos"}, {"ext": "json3", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "srv1", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "srv2", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "srv3", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "ttml", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "srt", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}, {"ext": "vtt", "url": "https://www.youtube.com/api/timedtext?v=dQw4w9Wg...", "name": "English", "impersonate": true, "__yt_dlp_client": "visionos"}]}}
"#;

    #[test]
    fn parser_accepts_the_field_selected_output_and_matches_the_full_dump_shape() {
        let selected = parse_transcript_tracks(OCCURRENCE, FIELD_SELECTED_SAMPLE).unwrap();
        assert!(selected.iter().any(|track| track.language_tag == "en"
            && track.source == YouTubeTranscriptSource::Uploader));
        assert!(selected
            .iter()
            .any(|track| track.source == YouTubeTranscriptSource::Automatic));
        assert!(selected.iter().all(|track| !track.formats.is_empty()));
        // A full dump-single-json result carries the same two fields among many others.
        let value: Value = serde_json::from_str(FIELD_SELECTED_SAMPLE).unwrap();
        let mut full = serde_json::Map::new();
        full.insert("id".to_string(), Value::from("dQw4w9WgXcQ"));
        full.insert("formats".to_string(), serde_json::json!([{"format_id": "18"}]));
        full.extend(value.as_object().unwrap().clone());
        let full = serde_json::to_string(&Value::Object(full)).unwrap();
        assert_eq!(parse_transcript_tracks(OCCURRENCE, &full).unwrap(), selected);
    }

    #[test]
    fn a_video_with_many_uploader_and_automatic_languages_does_not_hit_the_track_limit() {
        // YouTube offers ~160 automatic languages; a talk can add 100+ uploader ones.
        let languages = |prefix: &str, count: usize| {
            (0..count)
                .map(|index| format!(r#""{prefix}{index:03}":[{{"ext":"vtt"}}]"#))
                .collect::<Vec<_>>()
                .join(",")
        };
        let payload = format!(
            r#"{{"subtitles":{{{}}},"automatic_captions":{{{}}}}}"#,
            languages("u", 120),
            languages("a", 170)
        );
        let tracks = parse_transcript_tracks(OCCURRENCE, &payload).unwrap();
        assert_eq!(tracks.len(), 290);
        let too_many = format!(
            r#"{{"automatic_captions":{{{}}}}}"#,
            languages("a", MAX_TRANSCRIPT_TRACKS + 1)
        );
        // Past the cap the extra languages are dropped; the video does not fail.
        let tracks = parse_transcript_tracks(OCCURRENCE, &too_many).unwrap();
        assert_eq!(tracks.len(), MAX_TRANSCRIPT_TRACKS);
    }

    #[test]
    fn repeated_format_groups_dedupe_to_their_extensions_and_do_not_fail() {
        // Real shape from a production video: 182 automatic languages, each with 147 entries
        // (21 source groups of 7 extensions).  Trimmed to 3 languages, URLs shortened.
        let fixture = include_str!("fixtures/auto_captions_147_entries.json");
        let tracks = parse_transcript_tracks(OCCURRENCE, fixture).unwrap();
        assert_eq!(tracks.len(), 3);
        for track in &tracks {
            assert_eq!(track.formats, vec!["json3", "srt", "srv1", "srv2", "srv3", "ttml", "vtt"]);
            assert_eq!(track.source, YouTubeTranscriptSource::Automatic);
        }
        let value: Value = serde_json::from_str(fixture).unwrap();
        assert_eq!(value["automatic_captions"]["ab"].as_array().unwrap().len(), 147);
        // The same tracks come from the scan's own metadata.
        assert_eq!(tracks_from_scan_metadata(OCCURRENCE, &value).unwrap(), tracks);
    }

    #[test]
    fn more_distinct_extensions_than_the_cap_keep_the_known_ones() {
        let entries = (0..40)
            .map(|index| format!(r#"{{"ext":"x{index:02}"}}"#))
            .chain([r#"{"ext":"vtt"}"#.to_string()])
            .collect::<Vec<_>>()
            .join(",");
        let payload = format!(r#"{{"subtitles":{{"en":[{entries}]}}}}"#);
        let tracks = parse_transcript_tracks(OCCURRENCE, &payload).unwrap();
        assert_eq!(tracks[0].formats.len(), MAX_TRANSCRIPT_FORMATS_PER_TRACK);
        assert!(tracks[0].formats.contains(&"vtt".to_string()));
    }

    /// An ~11 MB, 182-language output like the production video's (URLs ~390 bytes).
    fn production_sized_captions() -> String {
        let url = format!("https://www.youtube.com/api/timedtext?v=-wreCvpBdso&{}", "x".repeat(340));
        let exts = ["json3", "srv1", "srv2", "srv3", "ttml", "srt", "vtt"];
        let languages = (0..182)
            .map(|language| {
                let entries = (0..147)
                    .map(|index| {
                        format!(
                            r#"{{"ext": "{}", "url": "{url}", "name": "Language {language}", "impersonate": true, "__yt_dlp_client": "visionos"}}"#,
                            exts[index % 7]
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(r#""l{language:03}": [{entries}]"#)
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(r#"{{"automatic_captions": {{{languages}}}}}"#)
    }

    #[test]
    fn an_eleven_megabyte_inspection_output_is_accepted() {
        // The first language is English, as in the production video.
        let output = production_sized_captions().replacen("\"l000\"", "\"en\"", 1);
        assert!(output.len() > 11_000_000, "{} bytes", output.len());
        assert!(output.len() > 4 * 1024 * 1024 && output.len() <= MAX_INSPECTION_OUTPUT_BYTES);
        let tracks = parse_transcript_tracks(OCCURRENCE, &output).unwrap();
        assert_eq!(tracks.len(), 182);
        assert!(tracks.iter().any(|track| track.language_tag == "en"));
        assert!(tracks.iter().all(|track| track.formats.len() == 7));
        let value: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(tracks_from_scan_metadata(OCCURRENCE, &value).unwrap(), tracks);
    }

    /// Live reproduction through the real managed supervisor and the installed
    /// helper pack.  Run with `LINKVAULT_DATA_DIR` pointing at the data folder
    /// that holds `media-toolchain` (for example `%TEMP%\lv-e2e`):
    /// `cargo test --lib live_inspection_sizes -- --ignored --nocapture`.
    #[test]
    #[ignore = "requires an installed media toolchain and network access"]
    fn live_inspection_sizes() {
        use crate::app::managed_process::DiscoveryOperation;
        use crate::providers::youtube::models::{ScanYouTubeSourceRequest, YouTubePlaylistMode};
        use crate::providers::youtube::scan::scan_source;
        let urls = std::env::var("LV_LIVE_URLS")
            .unwrap_or_else(|_| {
                "https://www.youtube.com/watch?v=jNQXAC9IVRw,https://www.youtube.com/watch?v=wbPMGczOVbk,https://www.youtube.com/watch?v=-wreCvpBdso"
                    .to_string()
            });
        for url in urls.split(',') {
            let operation = DiscoveryOperation::new();
            let plan = scan_source(
                &ScanYouTubeSourceRequest {
                    client_operation_id: "live-inspection-sizes".to_string(),
                    url: url.to_string(),
                    playlist_mode: Some(YouTubePlaylistMode::Video),
                },
                &operation,
            )
            .expect("scan");
            let item = plan.items[0].clone();
            eprintln!(
                "{url}: scan stored tracks = {:?}",
                item.transcript_inspection.as_ref().map(|stored| stored.tracks.len())
            );
            // The old dedicated run: the whole info dict.
            let mut full_args = inspection_args(&item);
            let print = full_args.iter().position(|arg| arg == "--print").unwrap();
            full_args.splice(print..print + 2, ["--dump-single-json".to_string()]);
            let output = run(
                invocation(full_args, MAX_INSPECTION_OUTPUT_BYTES),
                ManagedProcessContext::Discovery(&operation),
            )
            .expect("full dump run");
            eprintln!(
                "{url}: full dump stdout.len={} truncated={} status={:?}",
                output.stdout.len(),
                output.stdout_truncated,
                output.status
            );
            let check = ensure_inspection_output(&operation, &output);
            eprintln!("{url}: ensure_inspection_output = {check:?}");
            if check.is_ok() {
                let tracks = parse_transcript_tracks(&item.public.occurrence_id, &output.stdout);
                eprintln!("{url}: parse (full dump) = {:?}", tracks.as_ref().map(Vec::len));
            }
            // The field-selected dedicated run.
            let inspected = inspect_transcripts(&item, &operation).expect("field-selected inspection");
            eprintln!("{url}: field-selected tracks = {}", inspected.tracks.len());
            if let Some(stored) = item.transcript_inspection.as_ref() {
                assert_eq!(stored.tracks, inspected.tracks, "scan-derived tracks differ");
            }
        }
    }

    #[test]
    fn printed_length_matches_what_yt_dlp_really_prints() {
        // The sample is real `--print` output (Python-style separators plus the newline).
        let value: Value = serde_json::from_str(FIELD_SELECTED_SAMPLE).unwrap();
        let object = value.as_object().unwrap();
        assert_eq!(yt_dlp_printed_len(object), FIELD_SELECTED_SAMPLE.len());
        // Compact JSON is shorter, so measuring it would have been the laxer limit.
        assert!(serde_json::to_vec(&value).unwrap().len() + 1 < FIELD_SELECTED_SAMPLE.len());
    }

    #[test]
    fn printed_length_escapes_non_ascii_like_python() {
        let value: Value =
            serde_json::from_str(r#"{"subtitles":{"é":[{"name":"日本語 😀"}]},"other":1}"#).unwrap();
        // Python escapes every non-ASCII character, as a surrogate pair beyond the BMP.
        let expected = r#"{"subtitles": {""#.len() // up to the key
            + 6 // the key: one BMP character, written as a 6-byte \uXXXX escape
            + r#"": [{"name": ""#.len()
            + 3 * 6 // three BMP characters
            + 1 // the ASCII space
            + 12 // one astral character: a surrogate pair, two escapes
            + r#""}]}}"#.len()
            + 1; // the newline --print appends
        assert_eq!(yt_dlp_printed_len(value.as_object().unwrap()), expected);
        // Only the caption fields count.
        assert_eq!(yt_dlp_printed_len(&Map::new()), "{}".len() + 1);
    }

    #[test]
    fn scan_tracks_are_refused_by_printed_size_not_compact_size() {
        // One track whose format carries a long array: "0," is 2 bytes compact but "0, " is 3
        // printed, so the two sizes straddle the 4 MiB inspection limit.
        let captions = |zeros: usize| {
            let filler = vec!["0"; zeros].join(",");
            serde_json::from_str::<Value>(&format!(
                r#"{{"subtitles":{{"en":[{{"ext":"vtt","x":[{filler}]}}]}}}}"#
            ))
            .unwrap()
        };
        let limit = 4 * 1024 * 1024;
        let straddling = captions(1_600_000);
        let compact = serde_json::to_vec(&straddling).unwrap().len();
        let printed = yt_dlp_printed_len(straddling.as_object().unwrap());
        assert!(compact < limit && printed > limit);
        assert!(tracks_from_scan_metadata_within(OCCURRENCE, &straddling, limit).is_none());
        // Comfortably inside the limit in both forms: tracks are stored.
        let small = captions(1_000_000);
        assert!(yt_dlp_printed_len(small.as_object().unwrap()) < limit);
        assert_eq!(tracks_from_scan_metadata_within(OCCURRENCE, &small, limit).unwrap().len(), 1);
    }

    #[test]
    fn past_the_track_cap_uploader_english_and_original_language_tracks_survive() {
        let entry = r#"[{"ext":"vtt"}]"#;
        let automatic = (0..700)
            .map(|index| format!(r#""a{index:03}":{entry}"#))
            .chain(["\"en\"", "\"en-orig\"", "\"zz-orig\"", "\"en-GB\""].map(|key| format!("{key}:{entry}")))
            .collect::<Vec<_>>()
            .join(",");
        let uploader = (0..3)
            .map(|index| format!(r#""u{index}":{entry}"#))
            .collect::<Vec<_>>()
            .join(",");
        let payload = format!(r#"{{"subtitles":{{{uploader}}},"automatic_captions":{{{automatic}}}}}"#);
        let tracks = parse_transcript_tracks(OCCURRENCE, &payload).unwrap();
        assert_eq!(tracks.len(), MAX_TRANSCRIPT_TRACKS);
        let has = |tag: &str, source: YouTubeTranscriptSource| {
            tracks.iter().any(|track| track.language_tag == tag && track.source == source)
        };
        for tag in ["u0", "u1", "u2"] {
            assert!(has(tag, YouTubeTranscriptSource::Uploader), "{tag}");
        }
        for tag in ["en", "en-orig", "en-GB", "zz-orig"] {
            assert!(has(tag, YouTubeTranscriptSource::Automatic), "{tag}");
        }
        // The same input always yields the same, sorted result.
        assert_eq!(tracks, parse_transcript_tracks(OCCURRENCE, &payload).unwrap());
    }

    #[test]
    fn the_original_language_marker_keeps_its_literal_lowercase_form() {
        assert_eq!(normalize_language_tag("en-orig").as_deref(), Some("en-orig"));
        assert!(normalize_language_tag(&"a".repeat(32)).is_some());
        assert!(normalize_language_tag(&"a".repeat(33)).is_none());
        assert_eq!(normalize_language_tag("pt-BR-orig").as_deref(), Some("pt-BR-orig"));
        assert_eq!(normalize_language_tag("zh-hans").as_deref(), Some("zh-Hans"));
    }
}
