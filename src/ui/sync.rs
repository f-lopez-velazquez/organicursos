//! Picture and voice together.
//!
//! Sound that goes through Bluetooth headphones or a soundbar is heard 100–300 ms after the
//! player hands it over, so the picture seems to run ahead of the voice. This module holds the
//! picture back by that time (found by [`crate::media::output`]) and adds the person's own
//! fine tuning, which is remembered for each output: the correction that fixes the headphones
//! on the desk is not the one that fixes the TV.

use crate::media::output::{OutputInfo, OutputWatcher};
use crate::media::player::PlayerEngine;
use crate::models::AppSettingsPayload;

/// One press of the nudge keys or buttons.
pub(crate) const STEP_MS: i32 = 20;
/// How far the person's own correction may go either way.
pub(crate) const MAX_TRIM_MS: i32 = 1000;
/// Smaller changes in what the sound server reports are noise: ignoring them keeps the picture
/// from shifting by itself.
const AUTO_HYSTERESIS_MS: i32 = 25;
/// Identity used when the output is unknown (no sound server to ask).
const UNKNOWN_OUTPUT: &str = "default";

pub(crate) struct AudioSync {
    watcher: OutputWatcher,
    seen: u64,
    info: Option<OutputInfo>,
    /// The automatic part being applied (kept steady against small fluctuations).
    auto_applied: i32,
    applied_key: String,
}

impl AudioSync {
    pub fn new() -> Self {
        Self {
            watcher: OutputWatcher::spawn(),
            seen: 0,
            info: None,
            auto_applied: 0,
            applied_key: UNKNOWN_OUTPUT.to_string(),
        }
    }

    /// Once per frame. `audible`: sound is playing or about to (the output is watched only then).
    pub fn tick(&mut self, settings: &AppSettingsPayload, player: &mut PlayerEngine, audible: bool) {
        self.watcher.set_active(audible);
        if let Some(found) = self.watcher.changed(&mut self.seen) {
            self.info = Some(found);
        }
        self.apply(settings, player);
    }

    /// Looks at the output again soon (the sync panel was opened).
    pub fn refresh(&self) {
        self.watcher.refresh();
    }

    pub fn output(&self) -> Option<&OutputInfo> {
        self.info.as_ref()
    }

    /// Identity of the output the person's correction belongs to.
    pub fn key(&self) -> &str {
        self.info.as_ref().map_or(UNKNOWN_OUTPUT, |info| info.key.as_str())
    }

    /// What the person added by hand for this output.
    pub fn trim_ms(&self, settings: &AppSettingsPayload) -> i32 {
        settings.audio_sync_trims.get(self.key()).copied().unwrap_or(0)
    }

    /// What is compensated by itself, in ms.
    pub fn auto_ms(&self) -> i32 {
        self.auto_applied
    }

    /// Total the picture is held back, in ms (negative: moved ahead).
    pub fn total_ms(&self, settings: &AppSettingsPayload) -> i32 {
        self.auto_applied + self.trim_ms(settings)
    }

    /// Moves the person's correction by `delta` ms and applies it at once. Returns the new value.
    pub fn nudge(&mut self, settings: &mut AppSettingsPayload, player: &mut PlayerEngine, delta: i32) -> i32 {
        let trim = self.trim_ms(settings) + delta;
        self.set_trim(settings, player, trim)
    }

    pub fn set_trim(&mut self, settings: &mut AppSettingsPayload, player: &mut PlayerEngine, trim: i32) -> i32 {
        let trim = trim.clamp(-MAX_TRIM_MS, MAX_TRIM_MS);
        let key = self.key().to_string();
        if trim == 0 {
            settings.audio_sync_trims.remove(&key);
        } else {
            settings.audio_sync_trims.insert(key, trim);
        }
        self.apply(settings, player);
        trim
    }

    /// Forgets every correction made by hand (all outputs).
    pub fn clear_trims(&mut self, settings: &mut AppSettingsPayload, player: &mut PlayerEngine) {
        settings.audio_sync_trims.clear();
        self.apply(settings, player);
    }

    /// Applies the current settings right away (a switch was flipped).
    pub fn apply_now(&mut self, settings: &AppSettingsPayload, player: &mut PlayerEngine) {
        self.apply(settings, player);
    }

    fn apply(&mut self, settings: &AppSettingsPayload, player: &mut PlayerEngine) {
        let wanted = if settings.auto_audio_sync {
            self.info.as_ref().map_or(0, |info| info.auto_ms)
        } else {
            0
        };
        let key_changed = self.key() != self.applied_key;
        if key_changed || wanted == 0 || (wanted - self.auto_applied).abs() >= AUTO_HYSTERESIS_MS {
            self.auto_applied = wanted;
        }
        if key_changed {
            self.applied_key = self.key().to_string();
        }
        let total = self.total_ms(settings);
        if total != player.sync_offset_ms() {
            player.set_sync_offset_ms(total);
        }
    }

    #[cfg(test)]
    fn with_output(info: Option<OutputInfo>) -> Self {
        let mut sync = Self::new();
        sync.info = info;
        sync
    }
}

/// "+40 ms", "−20 ms", "0 ms".
pub(crate) fn format_ms(ms: i32) -> String {
    match ms {
        1.. => format!("+{ms} ms"),
        0 => "0 ms".to_string(),
        _ => format!("−{} ms", -ms),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::output::OutputKind;
    use crate::media::tools::MediaToolchain;

    fn player() -> PlayerEngine {
        PlayerEngine::new(MediaToolchain { ffmpeg: None, ffprobe: None, mpv: None })
    }

    fn soundbar(auto_ms: i32) -> OutputInfo {
        OutputInfo {
            key: "bt:68:52:10:7A:75:49".into(),
            label: "Soundbar".into(),
            kind: OutputKind::Bluetooth,
            codec: Some("sbc_xq".into()),
            reported_ms: None,
            auto_ms,
        }
    }

    fn laptop() -> OutputInfo {
        OutputInfo {
            key: "sink:alsa_output.analog-stereo".into(),
            label: "Audio Interno".into(),
            kind: OutputKind::Other,
            codec: None,
            reported_ms: None,
            auto_ms: 0,
        }
    }

    #[test]
    fn the_automatic_part_and_the_persons_part_add_up() {
        let mut settings = AppSettingsPayload::default();
        let mut engine = player();
        let mut sync = AudioSync::with_output(Some(soundbar(170)));
        sync.apply(&settings, &mut engine);
        assert_eq!(engine.sync_offset_ms(), 170);
        assert_eq!(sync.nudge(&mut settings, &mut engine, 2 * STEP_MS), 40);
        assert_eq!(engine.sync_offset_ms(), 210);
        assert_eq!(sync.total_ms(&settings), 210);
    }

    #[test]
    fn corrections_belong_to_the_output_they_were_made_for() {
        let mut settings = AppSettingsPayload::default();
        let mut engine = player();
        let mut sync = AudioSync::with_output(Some(soundbar(170)));
        sync.apply(&settings, &mut engine);
        sync.nudge(&mut settings, &mut engine, 60);
        // Unplug the soundbar: the laptop speakers have no correction of their own.
        sync.info = Some(laptop());
        sync.apply(&settings, &mut engine);
        assert_eq!(engine.sync_offset_ms(), 0);
        assert_eq!(sync.trim_ms(&settings), 0);
        // Back to the soundbar: its correction is still there.
        sync.info = Some(soundbar(170));
        sync.apply(&settings, &mut engine);
        assert_eq!(engine.sync_offset_ms(), 230);
    }

    #[test]
    fn turning_the_automatic_part_off_keeps_the_manual_one() {
        let mut settings = AppSettingsPayload::default();
        let mut engine = player();
        let mut sync = AudioSync::with_output(Some(soundbar(170)));
        sync.apply(&settings, &mut engine);
        sync.nudge(&mut settings, &mut engine, 40);
        settings.auto_audio_sync = false;
        sync.apply(&settings, &mut engine);
        assert_eq!(engine.sync_offset_ms(), 40);
    }

    #[test]
    fn small_fluctuations_of_the_estimate_do_not_move_the_picture() {
        let mut settings = AppSettingsPayload::default();
        let mut engine = player();
        let mut sync = AudioSync::with_output(Some(soundbar(170)));
        sync.apply(&settings, &mut engine);
        sync.info = Some(soundbar(185));
        sync.apply(&settings, &mut engine);
        assert_eq!(engine.sync_offset_ms(), 170, "15 ms is noise");
        sync.info = Some(soundbar(230));
        sync.apply(&settings, &mut engine);
        assert_eq!(engine.sync_offset_ms(), 230, "60 ms is real");
        settings.auto_audio_sync = true;
    }

    #[test]
    fn a_zero_correction_is_not_stored_and_limits_hold() {
        let mut settings = AppSettingsPayload::default();
        let mut engine = player();
        let mut sync = AudioSync::with_output(Some(laptop()));
        sync.nudge(&mut settings, &mut engine, 20);
        assert_eq!(settings.audio_sync_trims.len(), 1);
        sync.nudge(&mut settings, &mut engine, -20);
        assert!(settings.audio_sync_trims.is_empty());
        assert_eq!(sync.set_trim(&mut settings, &mut engine, 99_999), MAX_TRIM_MS);
        assert_eq!(sync.set_trim(&mut settings, &mut engine, -99_999), -MAX_TRIM_MS);
        sync.clear_trims(&mut settings, &mut engine);
        assert!(settings.audio_sync_trims.is_empty());
        assert_eq!(engine.sync_offset_ms(), 0);
    }

    #[test]
    fn without_a_known_output_the_correction_is_still_remembered() {
        let mut settings = AppSettingsPayload::default();
        let mut engine = player();
        let mut sync = AudioSync::with_output(None);
        sync.nudge(&mut settings, &mut engine, 100);
        assert_eq!(settings.audio_sync_trims.get(UNKNOWN_OUTPUT), Some(&100));
        assert_eq!(engine.sync_offset_ms(), 100);
    }

    #[test]
    fn milliseconds_read_with_their_sign() {
        assert_eq!(format_ms(40), "+40 ms");
        assert_eq!(format_ms(-20), "−20 ms");
        assert_eq!(format_ms(0), "0 ms");
    }

    #[test]
    fn corrections_survive_a_round_trip_through_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::storage::AppPaths::from_custom_root(dir.path()).unwrap();
        let db = crate::db::Database::open(paths).unwrap();
        let mut settings = AppSettingsPayload::default();
        settings.auto_audio_sync = false;
        settings.audio_sync_trims.insert("bt:AA:BB:CC:DD:EE:FF".into(), -40);
        db.save_settings(&settings).unwrap();
        let loaded = db.get_settings().unwrap();
        assert!(!loaded.auto_audio_sync);
        assert_eq!(loaded.audio_sync_trims.get("bt:AA:BB:CC:DD:EE:FF"), Some(&-40));
    }
}
