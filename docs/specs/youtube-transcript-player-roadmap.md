# YouTube transcript player roadmap

**Proposed.** A learner watching a saved video should be able to follow the
spoken text, select a sentence to replay it and switch languages without
losing their place. These are planned features.

This roadmap carries forward [PR #43](https://github.com/Howard-Starfield/LinkVault-Linkedin-Learning-Courses-Downloader/pull/43).
The [original proposal and verification matrix](https://github.com/Howard-Starfield/LinkVault-Linkedin-Learning-Courses-Downloader/blob/653c6f68597d636e8e2de78a0f8cc52faf025042/docs/specs/youtube-downloader-transcript-player-v1.md)
record the initial design. The existing downloader and player have since
shipped. Keep their current helper installation and shared workflow.

## Start with one saved track

The [player](../../apps/desktop/src/components/youtube/YouTubePlayerPane.tsx)
already supports local playback, seeking, progress and a captions toggle.
The [Rust playback service](../../apps/desktop/src-tauri/src/providers/youtube/playback.rs)
checks saved artifacts and can render normalized cues as WebVTT. The
[playback contract](../../apps/desktop/src/lib/youtube/types.ts) exposes one
optional subtitle URL per video. A transcript panel can deliver value before
downloads support multiple tracks.

1. **Read alongside the video.** Show timestamps and text in a collapsible
   panel beside the player. Stack it below the video when space is tight.
   Keep the panel usable with captions on the video turned off. If the track
   is missing or unreadable, explain why and keep playback available.
2. **Replay a sentence.** Make each cue a keyboard-accessible button.
   Clicking or pressing Enter or Space on a cue starting at 12,500 ms should
   seek to about 12.5 seconds. A paused video stays paused. A playing video
   continues playing. Keep focus on the selected cue.
3. **Follow playback.** Highlight the current cue after normal playback,
   seeking or resuming. Clear the highlight during gaps. Manual scrolling
   suspends automatic scrolling while the highlight continues to update.
   A visible **Follow playback** control returns to the current cue.

## Add languages in a separate change

Let learners save more than one track per video. Keep each exact language tag
and its uploader or automatic source distinct. Retain the original WebVTT
when provided and use normalized text for display. Reuse the
[transcript normalizer](../../apps/desktop/src-tauri/src/providers/youtube/transcript_normalizer.rs)
for rolling captions, timing and markup.

Extend the typed request, artifact manifest and playback response together.
Keep single-track archives readable. Rust should validate track identifiers
and resolve files within the saved library. The UI should receive only
verified cues or opaque media URLs. Switching tracks should update the panel
and optional video captions together without reloading the video, changing
the playback position or restarting a download.

## How to verify each milestone

| Check | Expected result |
| --- | --- |
| Existing archive, offline | A single saved track works without account access or a new download. A video without captions still plays. |
| Playback and navigation | Forward and backward seeks, resume, next video and late track loads never display cues from the previous video. |
| Accessibility | Keyboard focus remains visible. At minimum window size and 200% zoom, both the panel and player controls remain reachable. |
| Long transcript | Use indexed cue lookup or native cue events. Verify that a two-hour fixture scrolls without scanning or redrawing every cue on each tick. |
| Text and errors | Cover overlapping automatic captions, malformed timestamps, mixed scripts and right-to-left text. Render cue text as text. Reject files outside the library. |
| Multiple tracks | Switch between uploader and automatic tracks in the same language and between regional variants. Preserve playback and the selected caption visibility. |

Use fixtures for cue timing and keyboard behavior. Verify local media seeking,
caption loading and language changes in installed Windows WebView2 before
describing them as supported. Record the build, fixture and observed results.
