pub const PRODUCT_NAME: &str = "OrganiCursos";
pub const PRODUCT_IDENTIFIER: &str = "mx.web.zolvek.organicursos";
pub const CREATOR_NAME: &str = "Francisco López Velázquez";
pub const CONTACT_EMAIL: &str = "f.lopezvelazquez@ugto.mx";
pub const WEBSITE_URL: &str = "https://zolvek-mx.web.app";
pub const REPO_URL: &str = "https://github.com/f-lopez-velazquez/organicursos";
pub const ISSUES_URL: &str = "https://github.com/f-lopez-velazquez/organicursos/issues";
pub const DONATION_URL: &str = "https://paypal.me/FranciscoLopezVzqz";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const VAULT_DIR_NAME: &str = ".organicursos";
pub const LIBRARY_VAULT_FILE: &str = "state.json";
pub const COURSE_VAULT_FILE: &str = "course-state.json";

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "mov", "avi", "webm", "m4v", "ts", "flv", "mpg", "mpeg", "wmv", "3gp", "3g2",
    "ogv", "m2ts", "mts", "vob", "divx", "f4v", "asf", "rm", "rmvb", "m2v", "mxf", "dv", "m2t",
    "mpe", "m1v", "ogm", "qt", "mod", "tod", "trp", "wtv",
];
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "wav", "m4a", "aac", "ogg", "flac", "opus", "wma", "aiff", "aif", "m4b", "oga", "mka",
    "ac3", "dts", "ape", "wv", "amr", "mp2", "caf", "weba", "spx",
];
pub const DOCUMENT_EXTENSIONS: &[&str] = &[
    "pdf", "docx", "doc", "odt", "rtf", "txt", "md", "html", "htm", "pptx", "ppt", "odp", "key",
    "xlsx", "xls", "ods", "csv", "epub",
];
pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "vtt"];
pub const ARCHIVE_EXTENSIONS: &[&str] = &["zip"];
pub const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp"];
pub const UNSUPPORTED_ARCHIVE_EXTENSIONS: &[&str] = &["rar", "7z", "tar", "gz", "bz2"];

pub fn is_video_extension(ext: &str) -> bool {
    VIDEO_EXTENSIONS.contains(&ext)
}

pub fn is_audio_extension(ext: &str) -> bool {
    AUDIO_EXTENSIONS.contains(&ext)
}

pub fn is_document_extension(ext: &str) -> bool {
    DOCUMENT_EXTENSIONS.contains(&ext)
}

pub fn is_subtitle_extension(ext: &str) -> bool {
    SUBTITLE_EXTENSIONS.contains(&ext)
}

pub fn is_archive_extension(ext: &str) -> bool {
    ARCHIVE_EXTENSIONS.contains(&ext)
}

pub fn is_image_extension(ext: &str) -> bool {
    IMAGE_EXTENSIONS.contains(&ext)
}

pub fn is_supported_extension(ext: &str) -> bool {
    is_video_extension(ext)
        || is_audio_extension(ext)
        || is_document_extension(ext)
        || is_subtitle_extension(ext)
        || is_archive_extension(ext)
        || is_image_extension(ext)
}
