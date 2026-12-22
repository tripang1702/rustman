use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// What came back for a sent request, or why nothing did.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: HashMap<String, String>,
    pub body: String,
    /// Decoded bytes read.
    pub body_size: usize,
    /// Body bytes read off the wire, before `Content-Encoding` was decoded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_size: Option<u64>,
    /// The body was too large to keep whole; `body` holds only a prefix.
    pub body_stored: bool,
    #[serde(default)]
    pub is_binary: bool,
    /// Raw bytes of a binary body, for the live response's preview only.
    /// Never persisted, so history and collections don't fill with blobs.
    #[serde(skip)]
    pub binary_data: Option<Vec<u8>>,
    pub duration_ms: u64,
    pub error: Option<String>,
    /// The redirects followed to get here, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redirects: Vec<Redirect>,
}

/// A redirect that was followed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Redirect {
    pub status: u16,
    /// Where it led.
    pub to: String,
}

/// The rich preview a binary response's content type calls for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryPreviewKind {
    Spreadsheet,
    /// A raster image that can be decoded for an inline preview.
    Image,
    /// A binary type with no richer preview than "Binary response".
    Other,
}

impl HttpResponse {
    /// Which preview `binary_data` should be rendered with, from Content-Type
    /// (with an image signature fallback for servers that send a generic type).
    pub fn binary_preview_kind(&self) -> BinaryPreviewKind {
        let content_type = self
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .map(|(_, value)| value.to_ascii_lowercase())
            .unwrap_or_default();

        if content_type.contains("spreadsheet")
            || content_type.contains("ms-excel")
            || content_type.contains("opendocument.spreadsheet")
        {
            BinaryPreviewKind::Spreadsheet
        } else if (content_type.starts_with("image/") && !content_type.contains("svg"))
            || self.binary_data.as_deref().is_some_and(looks_like_image)
        {
            BinaryPreviewKind::Image
        } else {
            BinaryPreviewKind::Other
        }
    }

    /// Whether the Content-Type is HTML.
    pub fn is_html(&self) -> bool {
        self.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("content-type")
                && value.to_ascii_lowercase().contains("text/html")
        })
    }
}

/// Magic bytes of the raster formats the preview can decode. Used only when
/// Content-Type is missing or says something generic like octet-stream.
fn looks_like_image(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(&[0xff, 0xd8, 0xff])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP")
        || bytes.starts_with(b"BM")
        || bytes.starts_with(&[0x00, 0x00, 0x01, 0x00])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_content_type(content_type: &str) -> HttpResponse {
        HttpResponse {
            headers: HashMap::from([("Content-Type".to_owned(), content_type.to_owned())]),
            ..HttpResponse::default()
        }
    }

    #[test]
    fn image_content_types_are_recognised_as_image_previews() {
        for content_type in [
            "image/png",
            "IMAGE/JPEG",
            "image/webp; charset=binary",
            "image/gif",
            "image/bmp",
            "image/x-icon",
        ] {
            assert_eq!(
                with_content_type(content_type).binary_preview_kind(),
                BinaryPreviewKind::Image,
                "{content_type}"
            );
        }
    }

    #[test]
    fn svg_is_not_a_raster_image_preview() {
        assert_eq!(
            with_content_type("image/svg+xml").binary_preview_kind(),
            BinaryPreviewKind::Other
        );
    }

    #[test]
    fn a_generic_content_type_falls_back_to_the_image_signature() {
        let mut resp = with_content_type("application/octet-stream");
        resp.binary_data = Some(b"\x89PNG\r\n\x1a\nrest".to_vec());
        assert_eq!(resp.binary_preview_kind(), BinaryPreviewKind::Image);

        resp.binary_data = Some(b"%PDF-1.7".to_vec());
        assert_eq!(resp.binary_preview_kind(), BinaryPreviewKind::Other);

        resp.binary_data = None;
        assert_eq!(resp.binary_preview_kind(), BinaryPreviewKind::Other);
    }

    #[test]
    fn spreadsheets_keep_their_preview_kind() {
        let content_type = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
        assert_eq!(
            with_content_type(content_type).binary_preview_kind(),
            BinaryPreviewKind::Spreadsheet
        );
    }
}
