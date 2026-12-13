//! Where playback starts when a video is reopened.
//!
//! YouTube treats a video that was left near its end as finished and starts it
//! over, so the last few seconds are not played again on every visit. The
//! thresholds live here and nowhere else; the player only asks this module for
//! the initial position.

use crate::store;

/// A saved position this close to the end (at most) is treated as finished.
/// The cap keeps a two-hour video from restarting with minutes left.
pub const MAX_NEAR_END_SECONDS: f64 = 30.0;

/// Never restart a short video sooner than this, even if 5% is smaller.
pub const MIN_NEAR_END_SECONDS: f64 = 5.0;

/// The share of the video length that counts as "near the end".
pub const NEAR_END_FRACTION: f64 = 0.05;

/// The result of deciding where playback should start.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InitialPlaybackPosition {
    /// Start at the beginning; there was no usable saved position.
    StartFresh,
    /// Start at the beginning because the saved position was at or near the end.
    /// Callers should forget the persisted position so the next load starts over.
    StartBecauseNearEnd,
    /// Resume at the given positive offset.
    Resume(f64),
}

impl InitialPlaybackPosition {
    /// The offset to pass to the player, if playback should resume.
    pub fn offset(self) -> Option<f64> {
        match self {
            Self::Resume(position) => Some(position),
            Self::StartFresh | Self::StartBecauseNearEnd => None,
        }
    }

    /// Whether the saved position should be cleared from storage.
    pub fn should_clear_progress(self) -> bool {
        matches!(self, Self::StartBecauseNearEnd)
    }
}

/// The "mostly complete" window for a video of this length.
pub fn near_end_threshold(duration_seconds: f64) -> f64 {
    (duration_seconds * NEAR_END_FRACTION)
        .max(MIN_NEAR_END_SECONDS)
        .min(MAX_NEAR_END_SECONDS)
}

/// Decides where playback starts for a saved position and a known duration.
///
/// This is a pure function so the rules can be tested without a player, a
/// database or a media file. `duration_seconds` may be unknown (`0`, `NaN` or
/// infinite); live streams skip the rule entirely.
pub fn resolve_initial_position(
    saved_position: f64,
    duration_seconds: f64,
    is_live: bool,
) -> InitialPlaybackPosition {
    if is_live {
        return InitialPlaybackPosition::StartFresh;
    }

    // Without a usable length there is nothing to compare the saved position
    // with, so only resume when the position itself is valid.
    if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
        return if saved_position.is_finite() && saved_position > 0.0 {
            InitialPlaybackPosition::Resume(saved_position)
        } else {
            InitialPlaybackPosition::StartFresh
        };
    }

    if !saved_position.is_finite() || saved_position <= 0.0 {
        return InitialPlaybackPosition::StartFresh;
    }

    // A position at or past the end is stale: treat the video as finished and
    // start over. Clearing it also stops the same value being evaluated again.
    if saved_position >= duration_seconds {
        return InitialPlaybackPosition::StartBecauseNearEnd;
    }

    let remaining = duration_seconds - saved_position;
    if remaining <= near_end_threshold(duration_seconds) {
        InitialPlaybackPosition::StartBecauseNearEnd
    } else {
        InitialPlaybackPosition::Resume(saved_position)
    }
}

/// Reads a video's persisted position and decides where playback starts.
///
/// `duration_seconds` is the duration the player now knows. Unknown lengths
/// leave the rule off. When the near-end rule fires, the persisted progress is
/// reset to `0.0` so the next visit starts at the beginning too.
pub fn resolve_saved_position(
    video_id: &str,
    duration_seconds: f64,
    is_live: bool,
) -> InitialPlaybackPosition {
    if crate::incognito::active() || !store::settings_snapshot().history_enabled {
        return InitialPlaybackPosition::StartFresh;
    }
    let Some((saved_position, _)) = store::playback_position(video_id) else {
        return InitialPlaybackPosition::StartFresh;
    };
    let decision = resolve_initial_position(saved_position, duration_seconds, is_live);
    if decision.should_clear_progress() {
        store::clear_playback_progress(video_id, duration_seconds);
    }
    decision
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restarts_when_only_a_few_seconds_remain() {
        assert_eq!(
            resolve_initial_position(57.0, 60.0, false),
            InitialPlaybackPosition::StartBecauseNearEnd
        );
    }

    #[test]
    fn resumes_when_the_remaining_part_is_long_enough() {
        assert_eq!(
            resolve_initial_position(50.0, 60.0, false),
            InitialPlaybackPosition::Resume(50.0)
        );
    }

    #[test]
    fn caps_the_near_end_window_at_thirty_seconds() {
        // 15 s left of a 10-minute video: inside the 30 s cap, so start over.
        assert_eq!(
            resolve_initial_position(585.0, 600.0, false),
            InitialPlaybackPosition::StartBecauseNearEnd
        );
        // 60 s left: outside it, so resume.
        assert_eq!(
            resolve_initial_position(540.0, 600.0, false),
            InitialPlaybackPosition::Resume(540.0)
        );
        assert_eq!(near_end_threshold(600.0), 30.0);
        assert_eq!(near_end_threshold(1800.0), 30.0);
    }

    #[test]
    fn uses_a_five_second_floor_for_short_videos() {
        assert_eq!(
            resolve_initial_position(19.0, 20.0, false),
            InitialPlaybackPosition::StartBecauseNearEnd
        );
        assert_eq!(
            resolve_initial_position(14.0, 20.0, false),
            InitialPlaybackPosition::Resume(14.0)
        );
        assert_eq!(near_end_threshold(20.0), 5.0);
        assert_eq!(near_end_threshold(4.0), 5.0);
    }

    #[test]
    fn follows_the_configured_fraction_between_the_bounds() {
        assert_eq!(near_end_threshold(200.0), 10.0);
        assert_eq!(near_end_threshold(400.0), 20.0);
    }

    #[test]
    fn an_unknown_length_only_resumes_a_valid_position() {
        for duration in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                resolve_initial_position(120.0, duration, false),
                InitialPlaybackPosition::Resume(120.0),
                "duration {duration}"
            );
            assert_eq!(
                resolve_initial_position(0.0, duration, false),
                InitialPlaybackPosition::StartFresh,
                "duration {duration}"
            );
            assert_eq!(
                resolve_initial_position(f64::NAN, duration, false),
                InitialPlaybackPosition::StartFresh,
                "duration {duration}"
            );
        }
    }

    #[test]
    fn live_streams_skip_the_feature() {
        assert_eq!(
            resolve_initial_position(57.0, 60.0, true),
            InitialPlaybackPosition::StartFresh
        );
        assert_eq!(
            resolve_initial_position(120.0, 0.0, true),
            InitialPlaybackPosition::StartFresh
        );
    }

    #[test]
    fn a_position_at_or_past_the_end_starts_over() {
        assert_eq!(
            resolve_initial_position(600.0, 600.0, false),
            InitialPlaybackPosition::StartBecauseNearEnd
        );
        assert_eq!(
            resolve_initial_position(900.0, 600.0, false),
            InitialPlaybackPosition::StartBecauseNearEnd
        );
    }

    #[test]
    fn a_zero_or_negative_position_starts_fresh() {
        assert_eq!(
            resolve_initial_position(0.0, 600.0, false),
            InitialPlaybackPosition::StartFresh
        );
        assert_eq!(
            resolve_initial_position(-5.0, 600.0, false),
            InitialPlaybackPosition::StartFresh
        );
        assert_eq!(
            resolve_initial_position(f64::NAN, 600.0, false),
            InitialPlaybackPosition::StartFresh
        );
        assert_eq!(
            resolve_initial_position(f64::INFINITY, 600.0, false),
            InitialPlaybackPosition::StartFresh
        );
    }

    #[test]
    fn exactly_at_the_threshold_starts_over_but_just_outside_resumes() {
        // 600 s -> 30 s threshold
        assert_eq!(
            resolve_initial_position(570.0, 600.0, false),
            InitialPlaybackPosition::StartBecauseNearEnd
        );
        assert_eq!(
            resolve_initial_position(569.5, 600.0, false),
            InitialPlaybackPosition::Resume(569.5)
        );
    }

    #[test]
    fn only_the_near_end_result_asks_for_clearing() {
        assert!(!InitialPlaybackPosition::StartFresh.should_clear_progress());
        assert!(!InitialPlaybackPosition::Resume(50.0).should_clear_progress());
        assert!(InitialPlaybackPosition::StartBecauseNearEnd.should_clear_progress());
        assert_eq!(InitialPlaybackPosition::Resume(50.0).offset(), Some(50.0));
        assert_eq!(InitialPlaybackPosition::StartFresh.offset(), None);
        assert_eq!(InitialPlaybackPosition::StartBecauseNearEnd.offset(), None);
    }

    fn store_progress(video_id: &str, progress: f64, duration: f64) {
        crate::store::history_add(&crate::api::types::VideoItem {
            id: video_id.into(),
            ..Default::default()
        });
        crate::store::history_progress(video_id, progress, duration);
    }

    #[test]
    fn a_near_end_position_is_cleared_from_storage() {
        let video_id = "resume-near-end-test";
        store_progress(video_id, 585.0, 600.0);
        assert_eq!(
            resolve_saved_position(video_id, 600.0, false),
            InitialPlaybackPosition::StartBecauseNearEnd
        );
        assert_eq!(
            crate::store::playback_position(video_id),
            Some((0.0, 600.0))
        );
    }

    #[test]
    fn a_resumed_position_stays_in_storage() {
        let video_id = "resume-middle-test";
        store_progress(video_id, 300.0, 600.0);
        assert_eq!(
            resolve_saved_position(video_id, 600.0, false),
            InitialPlaybackPosition::Resume(300.0)
        );
        assert_eq!(
            crate::store::playback_position(video_id),
            Some((300.0, 600.0))
        );
    }

    #[test]
    fn an_empty_saved_position_is_not_rewritten() {
        let video_id = "resume-empty-test";
        store_progress(video_id, 0.0, 600.0);
        assert_eq!(
            resolve_saved_position(video_id, 600.0, false),
            InitialPlaybackPosition::StartFresh
        );
        assert_eq!(
            crate::store::playback_position(video_id),
            Some((0.0, 600.0))
        );
    }

    #[test]
    fn an_unknown_player_duration_does_not_use_the_stored_one() {
        let video_id = "resume-stored-duration-test";
        store_progress(video_id, 57.0, 60.0);
        assert_eq!(
            resolve_saved_position(video_id, 0.0, false),
            InitialPlaybackPosition::Resume(57.0)
        );
        assert_eq!(
            crate::store::playback_position(video_id),
            Some((57.0, 60.0))
        );
    }

    #[test]
    fn a_live_stream_never_clears_saved_progress() {
        let video_id = "resume-live-test";
        store_progress(video_id, 57.0, 60.0);
        assert_eq!(
            resolve_saved_position(video_id, 60.0, true),
            InitialPlaybackPosition::StartFresh
        );
        assert_eq!(
            crate::store::playback_position(video_id),
            Some((57.0, 60.0))
        );
    }
}
