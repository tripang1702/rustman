//! AWS Signature Version 4 signing. Everything is computed from the final
//! request reqwest is about to send: method, URL, headers and body bytes.

use std::collections::BTreeMap;

use hmac::{Hmac, KeyInit, Mac};
use reqwest::header::{HeaderName, HeaderValue};
use rustman_core::domain::model::AwsV4Auth;
use rustman_core::time::iso_timestamp_at;
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

/// Headers reqwest or the transport may add or rewrite, which `SigV4` must
/// not sign because their wire value can differ from the built request.
const UNSIGNED: &[&str] = &[
    "authorization",
    "connection",
    "content-length",
    "host",
    "proxy-authorization",
    "transfer-encoding",
    "user-agent",
    "accept-encoding",
];

/// Signs `request` in place, adding `X-Amz-Date`, `X-Amz-Content-Sha256`,
/// `X-Amz-Security-Token` when set, and `Authorization`. Does nothing when
/// the access key or secret is empty.
pub(crate) fn sign(
    request: &mut reqwest::Request,
    auth: &AwsV4Auth<String>,
    now_secs: u64,
) -> Result<(), String> {
    if auth.access_key_id.trim().is_empty() || auth.secret_access_key.is_empty() {
        return Ok(());
    }
    let iso = iso_timestamp_at(now_secs);
    let amz_date = iso.replace(['-', ':'], "");
    let date = &amz_date[..8];

    let payload_hash = match request.body() {
        None => hex::encode(Sha256::digest(b"")),
        Some(body) => match body.as_bytes() {
            Some(bytes) => hex::encode(Sha256::digest(bytes)),
            None => "UNSIGNED-PAYLOAD".to_owned(),
        },
    };

    let url = request.url().clone();
    let host = host_header(&url);
    let canonical_uri = canonical_uri(url.path());
    let canonical_query = canonical_query(&url);

    request.headers_mut().insert(
        HeaderName::from_static("x-amz-date"),
        HeaderValue::from_str(&amz_date).map_err(|e| e.to_string())?,
    );
    request.headers_mut().insert(
        HeaderName::from_static("x-amz-content-sha256"),
        HeaderValue::from_str(&payload_hash).map_err(|e| e.to_string())?,
    );
    if !auth.session_token.is_empty() {
        request.headers_mut().insert(
            HeaderName::from_static("x-amz-security-token"),
            HeaderValue::from_str(&auth.session_token).map_err(|e| e.to_string())?,
        );
    }

    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    headers.insert("host".to_owned(), vec![host]);
    for (name, value) in request.headers() {
        let name = name.as_str().to_ascii_lowercase();
        if UNSIGNED.contains(&name.as_str()) {
            continue;
        }
        let value = value.to_str().map_err(|e| e.to_string())?;
        let value = normalize_space(value);
        headers.entry(name).or_default().push(value);
    }
    let canonical_headers: String = headers
        .iter()
        .map(|(name, values)| format!("{name}:{}\n", values.join(",")))
        .collect();
    let signed_headers = headers.keys().cloned().collect::<Vec<_>>().join(";");

    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        request.method().as_str(),
        canonical_uri,
        canonical_query,
        canonical_headers,
        signed_headers,
        payload_hash
    );
    let region = if auth.region.trim().is_empty() {
        "us-east-1"
    } else {
        auth.region.trim()
    };
    let service = if auth.service.trim().is_empty() {
        "execute-api"
    } else {
        auth.service.trim()
    };
    let scope = format!("{date}/{region}/{service}/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex::encode(Sha256::digest(canonical_request.as_bytes()))
    );
    let signing_key = signing_key(&auth.secret_access_key, date, region, service);
    let signature = hex::encode(hmac(&signing_key, string_to_sign.as_bytes()));
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        auth.access_key_id.trim()
    );
    request.headers_mut().insert(
        reqwest::header::AUTHORIZATION,
        HeaderValue::from_str(&authorization).map_err(|e| e.to_string())?,
    );
    Ok(())
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC takes keys of any length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn signing_key(secret: &str, date: &str, region: &str, service: &str) -> Vec<u8> {
    let k_date = hmac(format!("AWS4{secret}").as_bytes(), date.as_bytes());
    let k_region = hmac(&k_date, region.as_bytes());
    let k_service = hmac(&k_region, service.as_bytes());
    hmac(&k_service, b"aws4_request")
}

fn host_header(url: &reqwest::Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// RFC 3986 encoding with `/` kept, as `SigV4`'s canonical URI requires.
/// Percent escapes already in the path stay single-encoded, since that is
/// what goes on the wire and what the server canonicalizes.
fn canonical_uri(path: &str) -> String {
    let path = if path.is_empty() { "/" } else { path };
    let bytes = path.as_bytes();
    let mut out = String::with_capacity(path.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            out.push('%');
            out.push(char::from(bytes[i + 1]).to_ascii_uppercase());
            out.push(char::from(bytes[i + 2]).to_ascii_uppercase());
            i += 3;
            continue;
        }
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
        i += 1;
    }
    out
}

fn canonical_query(url: &reqwest::Url) -> String {
    let mut pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (aws_encode(&k), aws_encode(&v)))
        .collect();
    pairs.sort();
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

fn aws_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn normalize_space(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> AwsV4Auth<String> {
        AwsV4Auth {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            session_token: String::new(),
            region: "us-east-1".into(),
            service: "iam".into(),
            profile_name: String::new(),
        }
    }

    #[test]
    fn signs_method_path_query_headers_and_body() {
        let client = reqwest::Client::new();
        let mut request = client
            .get("https://iam.amazonaws.com/?Action=ListUsers&Version=2010-05-08")
            .header("Content-Type", "application/json")
            .body("{\"a\":1}")
            .build()
            .unwrap();
        sign(&mut request, &auth(), 1_440_938_160).unwrap();
        let authorization = request
            .headers()
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert!(
            authorization.starts_with(
                "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/iam/aws4_request, SignedHeaders="
            ),
            "{authorization}"
        );
        assert!(authorization.contains("Signature="), "{authorization}");
        let date = request.headers().get("x-amz-date").unwrap();
        assert_eq!(date, "20150830T123600Z");
        let payload = request.headers().get("x-amz-content-sha256").unwrap();
        assert_eq!(
            payload,
            "015abd7f5cc57a2dd94b7590f04ad8084273905ee33ec5cebeae62276a97f862"
        );
        // The same request signs the same way twice.
        let mut again = client
            .get("https://iam.amazonaws.com/?Action=ListUsers&Version=2010-05-08")
            .header("Content-Type", "application/json")
            .body("{\"a\":1}")
            .build()
            .unwrap();
        sign(&mut again, &auth(), 1_440_938_160).unwrap();
        assert_eq!(
            again.headers().get("authorization").unwrap(),
            authorization.as_str()
        );
    }

    #[test]
    fn empty_credentials_do_not_sign() {
        let mut auth = auth();
        auth.access_key_id.clear();
        let mut request = reqwest::Client::new()
            .get("https://example.invalid/")
            .build()
            .unwrap();
        sign(&mut request, &auth, 0).unwrap();
        assert!(request.headers().get("authorization").is_none());
    }

    #[test]
    fn query_is_sorted_and_encoded_with_aws_rules() {
        let url = reqwest::Url::parse("https://x.io/a?b=2&a=hello world&a=1").unwrap();
        assert_eq!(canonical_query(&url), "a=1&a=hello%20world&b=2");
        assert_eq!(canonical_uri("/a b/c%20d"), "/a%20b/c%20d");
    }
}
