//! Images and files carried by messages, and fetching their bytes.
//!
//! Media comes through the SDK, never as a raw URL: homeservers require authenticated media
//! requests, and encrypted media is decrypted on the way in.

use matrix_sdk::media::{MediaFormat, MediaRequestParameters, MediaThumbnailSettings};
use matrix_sdk::ruma::api::client::media::get_content_thumbnail::v3::Method;
use matrix_sdk::ruma::events::room::MediaSource;
use matrix_sdk::ruma::{OwnedMxcUri, UInt};

use crate::SignedIn;

/// One piece of media in a message: the uploaded file and, when the sender made one, its
/// thumbnail. Two values are equal when they point at the same uploaded file.
#[derive(Clone, Debug)]
pub struct Media {
    source: MediaSource,
    thumbnail: Option<MediaSource>,
}

impl Media {
    #[must_use]
    pub const fn new(source: MediaSource, thumbnail: Option<MediaSource>) -> Self {
        Self { source, thumbnail }
    }

    /// Unencrypted media at `mxc` with no thumbnail, as the fake and tests make it.
    #[must_use]
    pub fn plain(mxc: &str) -> Self {
        Self::new(MediaSource::Plain(OwnedMxcUri::from(mxc)), None)
    }

    /// The uploaded file's `mxc://` URI. Identifies the media; it is not fetchable directly.
    #[must_use]
    pub fn key(&self) -> &str {
        uri(&self.source).as_str()
    }

    /// Whether the file is encrypted, so the server cannot make a thumbnail of it.
    #[must_use]
    pub const fn is_encrypted(&self) -> bool {
        matches!(self.source, MediaSource::Encrypted(_))
    }
}

impl PartialEq for Media {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for Media {}

fn uri(source: &MediaSource) -> &OwnedMxcUri {
    match source {
        MediaSource::Plain(uri) => uri,
        MediaSource::Encrypted(file) => &file.url,
    }
}

/// Which bytes to fetch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaSize {
    /// Something to show at about this size. May be the whole file: encrypted media without
    /// a thumbnail of its own cannot be thumbnailed by the server, so the caller scales it.
    Thumbnail { width: u32, height: u32 },
    /// A square of `side` pixels cut from the middle, for an avatar. Like `Thumbnail`, may be
    /// the whole file when the server cannot make one.
    Square { side: u32 },
    /// The uploaded file.
    Full,
}

/// Why media could not be fetched.
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("fetching media {key}: {source}")]
    Fetch {
        key: String,
        #[source]
        source: matrix_sdk::Error,
    },
}

/// The request for `media` at `size`: the sender's thumbnail when there is one, a server
/// thumbnail for plain media, else the whole file.
#[must_use]
pub fn request(media: &Media, size: MediaSize) -> MediaRequestParameters {
    match (size, &media.thumbnail, &media.source) {
        (MediaSize::Full, _, source)
        | (
            MediaSize::Thumbnail { .. } | MediaSize::Square { .. },
            None,
            source @ MediaSource::Encrypted(_),
        ) => MediaRequestParameters {
            source: source.clone(),
            format: MediaFormat::File,
        },
        (MediaSize::Thumbnail { .. } | MediaSize::Square { .. }, Some(thumbnail), _) => {
            MediaRequestParameters {
                source: thumbnail.clone(),
                format: MediaFormat::File,
            }
        }
        (MediaSize::Square { side }, None, source @ MediaSource::Plain(_)) => {
            MediaRequestParameters {
                source: source.clone(),
                format: MediaFormat::Thumbnail(MediaThumbnailSettings::with_method(
                    Method::Crop,
                    UInt::from(side),
                    UInt::from(side),
                )),
            }
        }
        (MediaSize::Thumbnail { width, height }, None, source @ MediaSource::Plain(_)) => {
            MediaRequestParameters {
                source: source.clone(),
                format: MediaFormat::Thumbnail(MediaThumbnailSettings::new(
                    UInt::from(width),
                    UInt::from(height),
                )),
            }
        }
    }
}

/// Fetch `media`'s bytes at `size`. The SDK caches them in its store.
///
/// # Errors
/// [`MediaError::Fetch`] when the homeserver request or decryption fails.
#[tracing::instrument(name = "media.fetch", skip_all, fields(key = media.key(), ?size))]
pub async fn fetch_media(
    signed_in: &SignedIn,
    media: &Media,
    size: MediaSize,
) -> Result<Vec<u8>, MediaError> {
    let request = request(media, size);
    let bytes = signed_in
        .client
        .media()
        .get_media_content(&request, true)
        .await
        .map_err(|source| MediaError::Fetch {
            key: media.key().to_owned(),
            source,
        })?;
    tracing::debug!(bytes = bytes.len(), "media fetched");
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const THUMB: MediaSize = MediaSize::Thumbnail {
        width: 320,
        height: 240,
    };

    #[test]
    fn plain_media_without_a_thumbnail_asks_the_server_for_one() {
        let request = request(&Media::plain("mxc://example.org/a"), THUMB);
        assert!(matches!(request.format, MediaFormat::Thumbnail(_)));
    }

    #[test]
    fn the_senders_thumbnail_wins_over_a_server_thumbnail() {
        let media = Media::new(
            MediaSource::Plain(OwnedMxcUri::from("mxc://example.org/a")),
            Some(MediaSource::Plain(OwnedMxcUri::from("mxc://example.org/t"))),
        );
        let request = request(&media, THUMB);
        assert!(matches!(request.format, MediaFormat::File));
        assert_eq!(uri(&request.source).as_str(), "mxc://example.org/t");
    }

    #[test]
    fn a_square_of_plain_media_is_cropped_by_the_server() {
        let request = request(
            &Media::plain("mxc://example.org/a"),
            MediaSize::Square { side: 96 },
        );
        let side = UInt::from(96u32);
        assert!(
            matches!(
                &request.format,
                MediaFormat::Thumbnail(settings)
                    if settings.method == Method::Crop
                        && settings.width == side
                        && settings.height == side
            ),
            "{:?}",
            request.format
        );
    }

    #[test]
    fn full_size_is_the_uploaded_file() {
        let request = request(&Media::plain("mxc://example.org/a"), MediaSize::Full);
        assert!(matches!(request.format, MediaFormat::File));
    }

    #[test]
    fn media_is_equal_by_its_uploaded_file() {
        let thumbed = Media::new(
            MediaSource::Plain(OwnedMxcUri::from("mxc://example.org/a")),
            Some(MediaSource::Plain(OwnedMxcUri::from("mxc://example.org/t"))),
        );
        assert_eq!(thumbed, Media::plain("mxc://example.org/a"));
        assert_ne!(thumbed, Media::plain("mxc://example.org/b"));
    }
}
