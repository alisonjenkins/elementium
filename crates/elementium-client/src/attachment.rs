//! What a file sent as a message is, judged from its name.

/// The media type of a file named `filename`, from its extension. Anything else is
/// `application/octet-stream`, which every client shows as a file to download.
#[must_use]
pub fn content_type(filename: &str) -> &'static str {
    let extension = filename
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "json" => "application/json",
        "txt" => "text/plain",
        "md" => "text/markdown",
        _ => "application/octet-stream",
    }
}

/// Whether a file named `filename` goes out as a picture rather than a file card.
#[must_use]
pub fn is_image(filename: &str) -> bool {
    content_type(filename).starts_with("image/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_extensions_get_their_type_in_any_case() {
        assert_eq!(content_type("cat.PNG"), "image/png");
        assert_eq!(content_type("photo.jpeg"), "image/jpeg");
        assert_eq!(content_type("notes.tar.zip"), "application/zip");
        assert!(is_image("a.webp"));
        assert!(!is_image("a.pdf"));
    }

    #[test]
    fn unknown_or_missing_extensions_are_plain_files() {
        assert_eq!(content_type("README"), "application/octet-stream");
        assert_eq!(content_type("data.xyz"), "application/octet-stream");
        assert_eq!(content_type(".png."), "application/octet-stream");
    }
}
