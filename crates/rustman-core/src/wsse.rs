//! WSSE `UsernameToken` authentication, as Bruno sends it: an `X-WSSE`
//! header whose `PasswordDigest` is the Base64 of the hex SHA-1 of
//! `nonce + created + password`.

use base64::{Engine as _, engine::general_purpose};
use sha1::{Digest, Sha1};

use crate::time::now_iso_timestamp;

/// The `X-WSSE` header value for `username`/`password`, with a fresh nonce
/// and the current time. `None` when either field is empty.
pub fn wsse_header(username: &str, password: &str) -> Option<String> {
    if username.is_empty() || password.is_empty() {
        return None;
    }
    Some(wsse_header_at(
        username,
        password,
        &format!("{:032x}", uuid::Uuid::new_v4().as_u128()),
        &now_iso_timestamp(),
    ))
}

/// [`wsse_header`] with the nonce and `Created` timestamp pinned, so tests
/// can check the exact value.
pub fn wsse_header_at(username: &str, password: &str, nonce: &str, created: &str) -> String {
    let hex_digest = hex::encode(Sha1::digest(
        format!("{nonce}{created}{password}").as_bytes(),
    ));
    let digest = general_purpose::STANDARD.encode(hex_digest.as_bytes());
    format!(
        "UsernameToken Username=\"{username}\", PasswordDigest=\"{digest}\", Nonce=\"{nonce}\", Created=\"{created}\""
    )
}

/// Whether a WSSE header is worth sending for these credentials.
pub fn wsse_credentials_present(username: &str, password: &str) -> bool {
    !username.is_empty() && !password.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_at_is_the_bruno_shape() {
        let header = wsse_header_at(
            "testuser",
            "testpass",
            "1234567890abcdef",
            "2026-01-01T00:00:00Z",
        );
        assert_eq!(
            header,
            "UsernameToken Username=\"testuser\", PasswordDigest=\"N2EwNGVmNWJhYTk5MDhhOTJkMTMxODRkYzRlMmNiZjJmMjAyYzk1Ng==\", Nonce=\"1234567890abcdef\", Created=\"2026-01-01T00:00:00Z\""
        );
        // The digest is deterministic for the same inputs.
        assert_eq!(
            header,
            wsse_header_at(
                "testuser",
                "testpass",
                "1234567890abcdef",
                "2026-01-01T00:00:00Z",
            )
        );
    }

    #[test]
    fn empty_credentials_send_no_header() {
        assert!(wsse_header("", "p").is_none());
        assert!(wsse_header("u", "").is_none());
        assert!(!wsse_credentials_present("", "p"));
        assert!(wsse_credentials_present("u", "p"));
    }

    #[test]
    fn a_fresh_header_carries_a_nonce_and_a_current_timestamp() {
        let header = wsse_header("u", "p").unwrap();
        assert!(header.contains("Nonce=\""));
        assert!(header.contains("Created=\"20"));
    }
}
