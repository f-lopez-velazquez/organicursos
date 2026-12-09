use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryRecord {
    pub id: i64,
    pub library_uuid: String,
    pub name: String,
    pub root_path: String,
    pub volume_label: Option<String>,
    pub portable_sync_enabled: bool,
    pub is_offline_only: bool,
    pub is_available: bool,
    pub has_portable_vault: bool,
    pub availability_message: Option<String>,
    pub last_synced_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CourseCard {
    pub id: i64,
    pub library_id: i64,
    pub course_uuid: String,
    pub relative_to_library: String,
    pub root_path: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub cover_path: Option<String>,
    pub category: Option<String>,
    pub difficulty: Option<String>,
    pub inferred_title: Option<String>,
    pub inferred_category: Option<String>,
    pub inferred_difficulty: Option<String>,
    pub suggested_description: Option<String>,
    pub inference_confidence: Option<f64>,
    pub lesson_count: i64,
    pub total_duration_seconds: i64,
    pub progress_percent: f64,
    pub last_lesson_id: Option<i64>,
    pub last_viewed_at: Option<String>,
    pub is_favorite: bool,
    pub is_available: bool,
    /// What the folder holds: a `course` or a `series` (episodes grouped in seasons).
    pub kind: String,
    /// The cover was chosen by the person (never replaced by the app).
    pub custom_cover: bool,
}

impl CourseCard {
    pub fn is_series(&self) -> bool {
        self.kind == "series"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CourseSection {
    pub id: i64,
    pub course_id: i64,
    pub title: String,
    pub position: i64,
    pub lessons: Vec<LessonSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CourseDetail {
    pub card: CourseCard,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub ai_tags: Vec<TagSuggestion>,
    pub similar_courses: Vec<CourseSimilarityRecord>,
    pub sections: Vec<CourseSection>,
    pub assets: Vec<LessonAssetRecord>,
    pub notes: Vec<NoteRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfo {
    pub duration_seconds: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub fps: Option<f64>,
    pub has_audio: Option<bool>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub container: Option<String>,
    #[serde(default)]
    pub subtitle_tracks: Vec<String>,
    /// Absolute stream index of the real video (skips embedded cover art).
    #[serde(default)]
    pub video_stream: Option<i64>,
    /// Absolute stream index of embedded cover art (`attached_pic`), if any.
    #[serde(default)]
    pub cover_stream: Option<i64>,
    /// Display rotation in degrees (phone recordings).
    #[serde(default)]
    pub rotation: Option<i64>,
    /// Which version of the analysis wrote this. Older ones are redone when the app learns to
    /// read more from the file (see `media::ffprobe::PROBE_VERSION`).
    #[serde(default)]
    pub probe_version: u32,
    /// What the file says about itself: episode or track title, synopsis, series, season...
    #[serde(default)]
    pub tags: MediaTags,
}

/// Descriptive information written inside a media file (container tags).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaTags {
    pub title: Option<String>,
    pub description: Option<String>,
    pub show: Option<String>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
}

impl MediaTags {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LessonSummary {
    pub id: i64,
    pub course_id: i64,
    pub section_id: Option<i64>,
    pub lesson_uuid: String,
    pub title: String,
    pub course_title: Option<String>,
    pub relative_path: String,
    pub absolute_path: String,
    pub content_fingerprint: Option<String>,
    pub file_size_bytes: i64,
    pub duration_seconds: Option<i64>,
    pub progress_seconds: i64,
    pub progress_percent: f64,
    pub speed: f64,
    pub volume: f64,
    pub last_viewed_at: Option<String>,
    pub completed: bool,
    pub subtitle_path: Option<String>,
    pub thumbnail_path: Option<String>,
    pub media_info: Option<MediaInfo>,
    pub is_available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LessonAssetRecord {
    pub id: i64,
    pub lesson_id: Option<i64>,
    pub course_id: Option<i64>,
    pub asset_kind: String,
    pub title: String,
    pub absolute_path: String,
    pub relative_path: String,
    pub extension: String,
    pub file_size_bytes: i64,
    pub extracted_text_preview: Option<String>,
    pub extracted_text: Option<String>,
    pub thumbnail_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteRecord {
    pub id: i64,
    pub sync_uuid: String,
    pub course_id: Option<i64>,
    pub lesson_id: Option<i64>,
    pub timestamp_seconds: Option<i64>,
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookmarkRecord {
    pub id: i64,
    pub sync_uuid: String,
    pub lesson_id: i64,
    pub timestamp_seconds: i64,
    pub label: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackDiagnostics {
    pub engine: String,
    pub container: Option<String>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub advisory: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LessonPlayerPayload {
    pub lesson: LessonSummary,
    pub notes: Vec<NoteRecord>,
    pub bookmarks: Vec<BookmarkRecord>,
    pub assets: Vec<LessonAssetRecord>,
    pub lesson_summary: Option<String>,
    pub lesson_transcript_preview: Option<String>,
    pub lesson_highlights: Vec<String>,
    pub next_lesson_id: Option<i64>,
    pub previous_lesson_id: Option<i64>,
    pub course_title: String,
    pub section_title: Option<String>,
    pub completion_threshold_percent: i64,
    pub playback_diagnostics: Option<PlaybackDiagnostics>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastSessionRecord {
    pub lesson_id: Option<i64>,
    pub course_id: Option<i64>,
    pub library_uuid: Option<String>,
    pub course_title: Option<String>,
    pub lesson_title: Option<String>,
    pub course_rel_path: Option<String>,
    pub lesson_rel_path: Option<String>,
    pub content_fingerprint: Option<String>,
    pub current_time_seconds: i64,
    pub duration_seconds: Option<i64>,
    pub progress_percent: f64,
    pub speed: f64,
    pub volume: f64,
    pub is_available: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryStartupAuditRecord {
    pub library_id: i64,
    pub library_name: String,
    pub root_path: String,
    pub is_available: bool,
    pub course_count: i64,
    pub lesson_count: i64,
    pub missing_course_roots: i64,
    pub missing_lesson_files: i64,
    pub needs_reindex: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardStats {
    pub courses: i64,
    pub lessons: i64,
    pub hours_watched: i64,
    pub active_libraries: i64,
    pub available_libraries: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardSnapshot {
    pub last_session: Option<LastSessionRecord>,
    pub continue_watching: Vec<LessonSummary>,
    pub recent_courses: Vec<CourseCard>,
    pub recently_viewed: Vec<LessonSummary>,
    pub recently_added: Vec<LessonSummary>,
    pub favorite_courses: Vec<CourseCard>,
    pub stats: DashboardStats,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagSuggestion {
    pub name: String,
    pub confidence: Option<f64>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CourseSimilarityRecord {
    pub course_id: i64,
    pub related_course_id: i64,
    pub similarity: f64,
    pub relation_kind: String,
    pub status: String,
    pub evidence: Option<String>,
    pub related_course: CourseCard,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub entity_type: String,
    pub entity_id: i64,
    pub title: String,
    pub snippet: String,
    pub score: f64,
    pub lexical_score: f64,
    pub semantic_score: f64,
    pub course_id: Option<i64>,
    pub lesson_id: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchFilters {
    pub category: String,
    pub difficulty: String,
    pub progress_state: Option<String>,
    pub favorite_only: bool,
    pub entity_type: Option<String>,
    pub file_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchInput {
    pub query: String,
    pub limit: Option<i64>,
    pub filters: SearchFilters,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteMutationInput {
    pub note_id: Option<i64>,
    pub course_id: Option<i64>,
    pub lesson_id: Option<i64>,
    pub timestamp_seconds: Option<i64>,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookmarkMutationInput {
    pub lesson_id: i64,
    pub timestamp_seconds: i64,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveProgressInput {
    pub lesson_id: i64,
    pub current_time_seconds: i64,
    pub speed: f64,
    pub volume: f64,
    pub completed: bool,
    pub capture_watch_history: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettingsPayload {
    pub locale: String,
    pub completion_threshold_percent: i64,
    pub internet_enrichment_enabled: bool,
    pub offline_mode_enabled: bool,
    pub thumbnail_quality: String,
    pub model_name: String,
    pub cover_enrichment_provider: String,
    pub card_density: String,
    pub reduced_motion: bool,
    pub ai_processing_enabled: bool,
    pub low_resource_mode: bool,
    pub auto_restore_last_lesson: bool,
    pub portable_vault_sync_enabled: bool,
    pub auto_detect_external_drives: bool,
    /// Plays the next lesson after a short countdown.
    pub autoplay_next: bool,
    /// Global playback speed (kept between lessons and sessions).
    pub playback_speed: f64,
    /// Global volume 0..1 (kept between lessons and sessions).
    pub playback_volume: f64,
    pub subtitles_enabled: bool,
    /// Course outline beside the video in windowed mode.
    pub side_panel_open: bool,
    /// How many times the app has been opened (the support note shows every fourth time).
    pub launch_count: u32,
    /// Unix seconds until which the support note stays hidden ("later" / already donated).
    pub support_snoozed_until: i64,
    /// Holds the picture back by the time the sound takes to be heard (Bluetooth, soundbars).
    pub auto_audio_sync: bool,
    /// The person's own picture/voice correction in ms, per audio output (see `media::output`).
    pub audio_sync_trims: std::collections::BTreeMap<String, i32>,
}

impl Default for AppSettingsPayload {
    fn default() -> Self {
        Self {
            locale: "es-MX".to_string(),
            completion_threshold_percent: 92,
            internet_enrichment_enabled: false,
            offline_mode_enabled: true,
            thumbnail_quality: "balanced".to_string(),
            model_name: "organicursos-rust-semantic-v1".to_string(),
            cover_enrichment_provider: "openverse".to_string(),
            card_density: "comfortable".to_string(),
            reduced_motion: false,
            ai_processing_enabled: true,
            low_resource_mode: false,
            auto_restore_last_lesson: false,
            portable_vault_sync_enabled: true,
            auto_detect_external_drives: true,
            autoplay_next: true,
            playback_speed: 1.0,
            playback_volume: 0.9,
            subtitles_enabled: true,
            side_panel_open: true,
            launch_count: 0,
            support_snoozed_until: 0,
            auto_audio_sync: true,
            audio_sync_trims: std::collections::BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRecord {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub target: Option<String>,
    pub message: Option<String>,
    pub progress: f64,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverCandidateRecord {
    pub id: i64,
    pub course_id: i64,
    pub source: String,
    pub local_path: Option<String>,
    pub remote_url: Option<String>,
    pub attribution: Option<String>,
    pub score: Option<f64>,
    pub status: String,
    pub selected_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteCoverSuggestion {
    pub id: String,
    pub provider: String,
    pub title: String,
    pub preview_url: String,
    pub remote_url: String,
    pub attribution: Option<String>,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageOverview {
    pub database_bytes: u64,
    pub thumbnail_cache_bytes: u64,
    pub imported_cover_bytes: u64,
    pub app_data_dir: String,
    pub cache_dir: String,
    pub backup_dir: String,
    pub latest_backup_path: Option<String>,
    pub latest_backup_at: Option<String>,
    pub latest_backup_bytes: u64,
    pub backup_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenseStatePayload {
    pub edition: String,
    pub status: String,
    pub activation_mode: String,
    pub license_id: Option<String>,
    pub licensed_to: Option<String>,
    pub email: Option<String>,
    pub company: Option<String>,
    pub issued_at: Option<String>,
    pub expires_at: Option<String>,
    pub activated_at: Option<String>,
    pub trial_started_at: Option<String>,
    pub trial_ends_at: Option<String>,
    pub trial_days_remaining: Option<i64>,
    pub grace_message: Option<String>,
    pub features: Vec<String>,
    pub public_key_configured: bool,
    pub can_start_trial: bool,
    pub token_last4: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationalProfilePayload {
    pub product_name: String,
    pub version: String,
    pub identifier: String,
    pub platform: String,
    pub arch: String,
    pub app_data_dir: String,
    pub cache_dir: String,
    pub database_path: String,
    pub vector_enabled: bool,
    pub ffmpeg_available: bool,
    pub ffprobe_available: bool,
    pub mpv_available: bool,
    pub license_public_key_configured: bool,
    pub portable_mode: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedVolume {
    pub name: String,
    pub mount_point: String,
    pub file_system: String,
    pub is_removable: bool,
    pub total_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredPortableVault {
    pub root_path: String,
    pub library_uuid: String,
    pub library_name: String,
    pub volume_label: String,
    pub is_removable: bool,
    pub is_course_only: bool,
    pub lessons_with_progress: usize,
    pub last_lesson_title: Option<String>,
    pub last_course_title: Option<String>,
    pub last_time_seconds: Option<i64>,
    pub updated_at: String,
    pub already_registered: bool,
    pub matches_disconnected_library_id: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct RelinkReport {
    pub relinked_libraries: Vec<(String, String, String)>, // (name, old_path, new_path)
    pub synced_libraries: usize,
    pub restored_lessons: usize,
    pub discovered_new_vaults: Vec<DiscoveredPortableVault>,
}

#[derive(Debug, Clone)]
pub struct PendingCourseAiDocument {
    pub course_id: i64,
    pub title: String,
    pub current_category: Option<String>,
    pub current_difficulty: Option<String>,
    pub existing_description: Option<String>,
    pub content_hash: String,
    pub text: String,
    pub lesson_count: i64,
    pub total_duration_seconds: i64,
}

#[derive(Debug, Clone)]
pub struct CourseInsightWriteInput {
    pub course_id: i64,
    pub inferred_title: Option<String>,
    pub inferred_category: Option<String>,
    pub inferred_difficulty: Option<String>,
    pub suggested_description: Option<String>,
    pub inference_confidence: Option<f64>,
    pub content_hash: String,
    pub model_name: String,
    pub evidence_json: Option<serde_json::Value>,
    pub tags: Vec<(String, Option<f64>)>,
}

#[derive(Debug, Clone)]
pub struct SimilarityCandidateInput {
    pub course_id: i64,
    pub related_course_id: i64,
    pub similarity: f64,
    pub relation_kind: String,
    pub evidence: Option<String>,
}

/// Per-library hints for course detection, stored in `libraries.scan_rules_json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ScanRules {
    /// Folders (relative to the library) that must be treated as one course.
    pub course_folders: Vec<String>,
    /// Folders (relative to the library) that contain several courses.
    pub collection_folders: Vec<String>,
    /// "course" | "collection" when the detector had to guess the library root.
    pub ambiguous_root: Option<String>,
    /// The user already confirmed how the root should be read.
    pub ambiguity_resolved: bool,
}
