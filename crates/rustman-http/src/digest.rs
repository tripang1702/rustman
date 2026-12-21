//! HTTP Digest access authentication (RFC 7616): parse the server's
//! `WWW-Authenticate: Digest` challenge and answer it with an `Authorization`
//! header.

use reqwest::header::{HeaderMap, WWW_AUTHENTICATE};

use crate::hash::{md5, sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Algorithm {
    Md5,
    Md5Sess,
    Sha256,
    Sha256Sess,
}

impl Algorithm {
    fn as_str(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Md5Sess => "MD5-sess",
            Self::Sha256 => "SHA-256",
            Self::Sha256Sess => "SHA-256-sess",
        }
    }

    fn is_sess(self) -> bool {
        matches!(self, Self::Md5Sess | Self::Sha256Sess)
    }

    fn hash(self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Md5 | Self::Md5Sess => md5(data).to_vec(),
            Self::Sha256 | Self::Sha256Sess => sha256(data).to_vec(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Challenge {
    pub realm: String,
    pub nonce: String,
    pub opaque: Option<String>,
    pub qop: Option<Vec<String>>,
    pub algorithm: Algorithm,
    pub stale: bool,
}

/// The first Digest challenge among the response's `WWW-Authenticate`
/// headers, or `None` when the server offered no Digest scheme.
pub(crate) fn challenge(headers: &HeaderMap) -> Result<Option<Challenge>, String> {
    for value in headers.get_all(WWW_AUTHENTICATE) {
        let text = value
            .to_str()
            .map_err(|_| "invalid WWW-Authenticate header".to_owned())?;
        for (scheme, params) in parse_challenges(text) {
            if scheme.eq_ignore_ascii_case("digest") {
                return challenge_from_params(params).map(Some);
            }
        }
    }
    Ok(None)
}

fn challenge_from_params(params: Vec<(String, String)>) -> Result<Challenge, String> {
    let mut realm = String::new();
    let mut nonce = None;
    let mut opaque = None;
    let mut qop = None;
    let mut algorithm = Algorithm::Md5;
    let mut had_algorithm = false;
    let mut stale = false;

    for (key, value) in params {
        match key.as_str() {
            "realm" => realm = value,
            "nonce" => nonce = Some(value),
            "opaque" => opaque = (!value.is_empty()).then_some(value),
            "qop" => {
                let options: Vec<String> = value
                    .split(',')
                    .map(|part| part.trim().to_owned())
                    .filter(|part| !part.is_empty())
                    .collect();
                qop = (!options.is_empty()).then_some(options);
            }
            "algorithm" => {
                had_algorithm = true;
                algorithm = match value.to_ascii_uppercase().as_str() {
                    "MD5" => Algorithm::Md5,
                    "MD5-SESS" => Algorithm::Md5Sess,
                    "SHA-256" => Algorithm::Sha256,
                    "SHA-256-SESS" => Algorithm::Sha256Sess,
                    other => {
                        return Err(format!(
                            "unsupported Digest algorithm \"{other}\" (Rustman supports MD5, MD5-sess, SHA-256 and SHA-256-sess)"
                        ));
                    }
                };
            }
            "stale" => stale = value.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    let nonce = nonce
        .filter(|nonce| !nonce.is_empty())
        .ok_or_else(|| "Digest challenge has no nonce".to_owned())?;
    if !had_algorithm {
        algorithm = Algorithm::Md5;
    }
    Ok(Challenge {
        realm,
        nonce,
        opaque,
        qop,
        algorithm,
        stale,
    })
}

/// Splits `input` on commas that are outside quoted strings.
fn split_segments(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut escaped = false;
    for (i, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_quotes {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
            continue;
        }
        if ch == '"' {
            in_quotes = true;
        } else if ch == ',' {
            out.push(&input[start..i]);
            start = i + 1;
        }
    }
    out.push(&input[start..]);
    out
}

fn token_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(ch)
}

fn token_end(text: &str) -> usize {
    text.char_indices()
        .find(|(_, ch)| !token_char(*ch))
        .map_or(text.len(), |(i, _)| i)
}

fn parse_param(segment: &str) -> Option<(String, String)> {
    let segment = segment.trim();
    let end = token_end(segment);
    if end == 0 {
        return None;
    }
    let key = &segment[..end];
    let rest = segment[end..].trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let value = if let Some(quoted) = rest.strip_prefix('"') {
        let mut value = String::new();
        let mut chars = quoted.chars();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => {
                    if let Some(next) = chars.next() {
                        value.push(next);
                    }
                }
                '"' => {
                    closed = true;
                    break;
                }
                other => value.push(other),
            }
        }
        if !closed {
            return None;
        }
        value
    } else {
        rest.trim().to_owned()
    };
    Some((key.to_ascii_lowercase(), value))
}

fn parse_challenges(value: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut out: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for segment in split_segments(value) {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }
        let end = token_end(segment);
        if end == 0 {
            continue;
        }
        let first = &segment[..end];
        let rest = segment[end..].trim_start();
        if rest.starts_with('=') {
            if let Some((key, value)) = parse_param(segment)
                && let Some((_, params)) = out.last_mut()
            {
                params.push((key, value));
            }
            continue;
        }
        let mut params = Vec::new();
        if let Some(param) = parse_param(rest) {
            params.push(param);
        }
        out.push((first.to_owned(), params));
    }
    out
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '"' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// A fresh client nonce. `uuid`'s v4 generator gives us the randomness.
pub(crate) fn new_cnonce() -> String {
    hex(&uuid::Uuid::new_v4().into_bytes())
}

/// Builds the `Authorization: Digest …` value for `challenge`.
///
/// `cnonce` is an argument rather than generated here so tests can pin it.
pub(crate) fn authorization(
    challenge: &Challenge,
    username: &str,
    password: &str,
    method: &str,
    uri: &str,
    body: Option<&[u8]>,
    cnonce: &str,
) -> Result<String, String> {
    let qop = match &challenge.qop {
        None => None,
        Some(options) => {
            if options.iter().any(|q| q.eq_ignore_ascii_case("auth")) {
                Some("auth")
            } else if options.iter().any(|q| q.eq_ignore_ascii_case("auth-int")) {
                if body.is_none() {
                    return Err(
                        "Digest auth-int needs the request body, which a streamed upload can't provide"
                            .to_owned(),
                    );
                }
                Some("auth-int")
            } else {
                return Err(format!(
                    "unsupported Digest qop \"{}\" (Rustman supports auth and auth-int)",
                    options.join(", ")
                ));
            }
        }
    };

    let alg = challenge.algorithm;
    let mut ha1 = hex(&alg.hash(format!("{username}:{}:{password}", challenge.realm).as_bytes()));
    if alg.is_sess() {
        ha1 = hex(&alg.hash(format!("{ha1}:{}:{cnonce}", challenge.nonce).as_bytes()));
    }
    let ha2 = match qop {
        Some("auth-int") => {
            let body_hash = hex(&alg.hash(body.unwrap_or_default()));
            hex(&alg.hash(format!("{method}:{uri}:{body_hash}").as_bytes()))
        }
        _ => hex(&alg.hash(format!("{method}:{uri}").as_bytes())),
    };
    let response = match qop {
        Some(qop) => hex(&alg
            .hash(format!("{ha1}:{}:00000001:{cnonce}:{qop}:{ha2}", challenge.nonce).as_bytes())),
        None => hex(&alg.hash(format!("{ha1}:{}:{ha2}", challenge.nonce).as_bytes())),
    };

    let mut header = format!(
        "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", algorithm={}",
        escape(username),
        escape(&challenge.realm),
        escape(&challenge.nonce),
        escape(uri),
        alg.as_str(),
    );
    if let Some(qop) = qop {
        use std::fmt::Write as _;
        let _ = write!(
            header,
            ", qop={qop}, nc=00000001, cnonce=\"{}\", response=\"{response}\"",
            escape(cnonce)
        );
    } else {
        use std::fmt::Write as _;
        let _ = write!(header, ", response=\"{response}\"");
    }
    if let Some(opaque) = &challenge.opaque {
        use std::fmt::Write as _;
        let _ = write!(header, ", opaque=\"{}\"", escape(opaque));
    }
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_map(value: &str) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert(WWW_AUTHENTICATE, value.parse().unwrap());
        map
    }

    #[test]
    fn parses_a_simple_challenge() {
        let challenge = challenge(&header_map(
            r#"Digest realm="http-auth@example.org", qop="auth,auth-int", algorithm=SHA-256, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v", opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#,
        ))
        .unwrap()
        .unwrap();
        assert_eq!(challenge.realm, "http-auth@example.org");
        assert_eq!(
            challenge.nonce,
            "7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v"
        );
        assert_eq!(challenge.algorithm, Algorithm::Sha256);
        assert_eq!(
            challenge.qop,
            Some(vec!["auth".to_owned(), "auth-int".to_owned()])
        );
        assert_eq!(
            challenge.opaque.as_deref(),
            Some("FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS")
        );
        assert!(!challenge.stale);
    }

    #[test]
    fn finds_digest_among_other_schemes_and_respects_quotes() {
        let parsed = challenge(&header_map(
            r#"Basic realm="a, b", Digest realm="a \"quoted\" realm", nonce="n", stale=true"#,
        ))
        .unwrap()
        .unwrap();
        assert_eq!(parsed.realm, r#"a "quoted" realm"#);
        assert_eq!(parsed.nonce, "n");
        assert!(parsed.stale);
        assert!(parsed.qop.is_none());

        let map = HeaderMap::from_iter([
            (
                WWW_AUTHENTICATE,
                "Basic realm=\"x\""
                    .parse::<reqwest::header::HeaderValue>()
                    .unwrap(),
            ),
            (
                WWW_AUTHENTICATE,
                "Digest realm=\"y\", nonce=\"m\""
                    .parse::<reqwest::header::HeaderValue>()
                    .unwrap(),
            ),
        ]);
        assert_eq!(challenge(&map).unwrap().unwrap().nonce, "m");
    }

    #[test]
    fn rejects_missing_nonce_and_unsupported_algorithm() {
        assert!(challenge(&header_map(r#"Digest realm="x""#)).is_err());
        assert!(
            challenge(&header_map(
                r#"Digest realm="x", nonce="n", algorithm=SHA-512-256"#
            ))
            .is_err()
        );
        assert!(
            challenge(&header_map("Basic realm=\"x\""))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn md5_response_matches_rfc_7616_example() {
        let challenge = Challenge {
            realm: "http-auth@example.org".into(),
            nonce: "7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v".into(),
            opaque: Some("FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS".into()),
            qop: Some(vec!["auth".into(), "auth-int".into()]),
            algorithm: Algorithm::Md5,
            stale: false,
        };
        let value = authorization(
            &challenge,
            "Mufasa",
            "Circle of Life",
            "GET",
            "/dir/index.html",
            None,
            "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ",
        )
        .unwrap();
        assert!(value.starts_with("Digest username=\"Mufasa\", realm=\"http-auth@example.org\""));
        assert!(value.contains("algorithm=MD5"));
        assert!(value.contains("qop=auth, nc=00000001"));
        assert!(value.contains("response=\"8ca523f5e9506fed4657c9700eebdbec\""));
        assert!(value.contains("opaque=\"FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS\""));
    }

    #[test]
    fn sha256_response_matches_rfc_7616_example() {
        let challenge = Challenge {
            realm: "http-auth@example.org".into(),
            nonce: "7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v".into(),
            opaque: None,
            qop: Some(vec!["auth".into()]),
            algorithm: Algorithm::Sha256,
            stale: false,
        };
        let value = authorization(
            &challenge,
            "Mufasa",
            "Circle of Life",
            "GET",
            "/dir/index.html",
            None,
            "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ",
        )
        .unwrap();
        assert!(value.contains("algorithm=SHA-256"));
        assert!(value.contains(
            "response=\"753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1\""
        ));
    }

    #[test]
    fn auth_int_hashes_the_body() {
        let challenge = Challenge {
            realm: "r".into(),
            nonce: "n".into(),
            opaque: None,
            qop: Some(vec!["auth-int".into()]),
            algorithm: Algorithm::Md5,
            stale: false,
        };
        let with_body =
            authorization(&challenge, "u", "p", "POST", "/x", Some(b"hello"), "c").unwrap();
        let empty = authorization(&challenge, "u", "p", "POST", "/x", Some(b""), "c").unwrap();
        assert_ne!(with_body, empty);
        let streamed = authorization(&challenge, "u", "p", "POST", "/x", None, "c");
        assert!(streamed.unwrap_err().contains("auth-int"));
    }

    #[test]
    fn legacy_no_qop_response_is_supported() {
        let challenge = Challenge {
            realm: "r".into(),
            nonce: "n".into(),
            opaque: None,
            qop: None,
            algorithm: Algorithm::Md5,
            stale: false,
        };
        let value = authorization(&challenge, "u", "p", "GET", "/x", None, "c").unwrap();
        assert!(!value.contains("qop="));
        assert!(value.contains("response=\""));
    }
}
