//! Snapshot tests for the code generators: one fixture per target covering a
//! JSON request with auth, a urlencoded form and a multipart upload.

use std::path::PathBuf;

use rustman_core::domain::headers::Headers;
use rustman_core::domain::model::{Auth, AwsV4Auth};
use rustman_core::domain::request::{ApiKeyLocation, HttpMethod};
use rustman_core::domain::resolved::{FieldValue, ResolvedBody, ResolvedField, ResolvedRequest};
use rustman_formats::codegen::{Target, generate};

fn json_request() -> ResolvedRequest<'static> {
    let headers: Headers = [
        ("Authorization", "Bearer stale"),
        ("Content-Type", "application/json"),
        ("X-Trace", "abc123"),
    ]
    .into_iter()
    .collect();
    ResolvedRequest {
        method: HttpMethod::Post,
        url: "https://api.example.com/v1/items".into(),
        query: vec![("tag".into(), "a b".into())],
        headers,
        auth: Auth::Bearer {
            token: "secret-token".into(),
        },
        body: ResolvedBody::Json("{\"name\":\"Rustman\"}".into()),
    }
}

fn form_request() -> ResolvedRequest<'static> {
    let headers: Headers = [("X-Trace", "abc123")].into_iter().collect();
    ResolvedRequest {
        method: HttpMethod::Post,
        url: "https://api.example.com/login".into(),
        query: Vec::new(),
        headers,
        auth: Auth::None,
        body: ResolvedBody::FormUrlEncoded(vec![
            ResolvedField {
                name: "user".into(),
                value: FieldValue::Text("rustman".into()),
            },
            ResolvedField {
                name: "note".into(),
                value: FieldValue::Text("a b&c".into()),
            },
        ]),
    }
}

fn multipart_request() -> ResolvedRequest<'static> {
    let headers: Headers = [("X-Trace", "abc123")].into_iter().collect();
    ResolvedRequest {
        method: HttpMethod::Post,
        url: "https://api.example.com/upload".into(),
        query: Vec::new(),
        headers,
        auth: Auth::None,
        body: ResolvedBody::Form(vec![
            ResolvedField {
                name: "name".into(),
                value: FieldValue::Text("rustman".into()),
            },
            ResolvedField {
                name: "avatar".into(),
                value: FieldValue::File {
                    file_name: Some("avatar.png"),
                    data: None,
                    mime_type: Some("image/png"),
                },
            },
        ]),
    }
}

fn target_name(target: Target) -> &'static str {
    match target {
        Target::Curl => "curl",
        Target::Python => "python_requests",
        Target::PythonHttpx => "python_httpx",
        Target::JavaScript => "javascript_fetch",
        Target::JavaScriptAxios => "javascript_axios",
        Target::Go => "go",
        Target::Java => "java",
        Target::Rust => "rust",
        Target::Php => "php",
        Target::Ruby => "ruby",
        Target::CSharp => "csharp",
        Target::Kotlin => "kotlin",
        Target::Swift => "swift",
        Target::Har => "har",
    }
}

fn snapshots(target: Target) -> String {
    let mut out = String::new();
    for (case, request) in [
        ("json", json_request()),
        ("urlencoded", form_request()),
        ("multipart", multipart_request()),
    ] {
        let generated = generate(&request, target).expect("snapshot request generates");
        out.push_str(&format!("--- {case} ---\n{generated}\n"));
    }
    out
}

fn fixture_path(target: Target) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/codegen")
        .join(format!("{}.snap", target_name(target)))
}

fn assert_snapshot(target: Target) {
    let actual = snapshots(target);
    let path = fixture_path(target);
    let bless = std::env::var_os("RUSTMAN_BLESS").is_some_and(|value| value == "1");
    if bless {
        assert!(
            std::env::var_os("CI").is_none(),
            "RUSTMAN_BLESS is refused in CI: bless locally and commit the reviewed diff"
        );
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "{} is unreadable ({error}). Generate it with RUSTMAN_BLESS=1 cargo test",
            path.display()
        )
    });
    assert_eq!(
        actual,
        expected,
        "{} changed; review it, then regenerate with RUSTMAN_BLESS=1 cargo test",
        path.display()
    );
}

#[test]
fn curl_snapshot() {
    assert_snapshot(Target::Curl);
}

#[test]
fn python_requests_snapshot() {
    assert_snapshot(Target::Python);
}

#[test]
fn python_httpx_snapshot() {
    assert_snapshot(Target::PythonHttpx);
}

#[test]
fn javascript_fetch_snapshot() {
    assert_snapshot(Target::JavaScript);
}

#[test]
fn javascript_axios_snapshot() {
    assert_snapshot(Target::JavaScriptAxios);
}

#[test]
fn go_snapshot() {
    assert_snapshot(Target::Go);
}

#[test]
fn java_snapshot() {
    assert_snapshot(Target::Java);
}

#[test]
fn rust_snapshot() {
    assert_snapshot(Target::Rust);
}

#[test]
fn php_snapshot() {
    assert_snapshot(Target::Php);
}

#[test]
fn ruby_snapshot() {
    assert_snapshot(Target::Ruby);
}

#[test]
fn csharp_snapshot() {
    assert_snapshot(Target::CSharp);
}

#[test]
fn kotlin_snapshot() {
    assert_snapshot(Target::Kotlin);
}

#[test]
fn swift_snapshot() {
    assert_snapshot(Target::Swift);
}

#[test]
fn har_snapshot() {
    assert_snapshot(Target::Har);
}

#[test]
fn har_output_is_valid_har_1_2() {
    let output = generate(&json_request(), Target::Har).unwrap();
    let har: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(har["log"]["version"], "1.2");
    let request = &har["log"]["entries"][0]["request"];
    assert_eq!(request["method"], "POST");
    assert_eq!(request["url"], "https://api.example.com/v1/items?tag=a%20b");
    assert_eq!(request["queryString"][0]["name"], "tag");
    assert_eq!(request["queryString"][0]["value"], "a b");
    assert_eq!(request["headers"][0]["name"], "Authorization");
    assert_eq!(request["headers"][0]["value"], "Bearer secret-token");
    assert_eq!(request["postData"]["mimeType"], "application/json");
    assert_eq!(request["postData"]["text"], "{\"name\":\"Rustman\"}");

    let multipart = generate(&multipart_request(), Target::Har).unwrap();
    let har: serde_json::Value = serde_json::from_str(&multipart).unwrap();
    let post = &har["log"]["entries"][0]["request"]["postData"];
    assert_eq!(post["mimeType"], "multipart/form-data");
    assert_eq!(post["params"][1]["name"], "avatar");
    assert_eq!(post["params"][1]["fileName"], "avatar.png");
    assert_eq!(post["params"][1]["contentType"], "image/png");
}

#[test]
fn every_generator_reports_invalid_graphql_variables() {
    let request = ResolvedRequest {
        method: HttpMethod::Post,
        url: "https://api.example.com/graphql".into(),
        query: Vec::new(),
        headers: Headers::default(),
        auth: Auth::None,
        body: ResolvedBody::GraphQl {
            query: "query { viewer { id } }".into(),
            variables: "not json".into(),
            operation: String::new(),
        },
    };
    for &target in Target::ALL {
        let error = generate(&request, target).unwrap_err();
        assert!(!error.is_empty(), "{target:?} returned an empty error");
    }
}

#[test]
fn auth_applies_as_sent_in_every_language() {
    for &target in Target::ALL {
        if target == Target::Curl {
            continue;
        }
        let mut request = json_request();
        request.body = ResolvedBody::None;
        request.auth = Auth::None;
        request.headers = Headers::default();
        request.query.clear();
        request.headers.push("Authorization", "stale");
        request.auth = Auth::Basic {
            user: "user".into(),
            pass: "pass".into(),
        };
        let output = generate(&request, target).unwrap();
        assert!(
            output.contains("Basic dXNlcjpwYXNz"),
            "{target:?} missing basic auth: {output}"
        );
        assert!(
            !output.contains("stale"),
            "{target:?} kept stale auth: {output}"
        );

        request.auth = Auth::ApiKey {
            name: "api_key".into(),
            value: "k".into(),
            location: ApiKeyLocation::Query,
        };
        let output = generate(&request, target).unwrap();
        assert!(
            output.contains("api_key=k"),
            "{target:?} missing query API key: {output}"
        );
    }
}

#[test]
fn aws_v4_auth_is_called_out_in_every_generator() {
    let mut request = json_request();
    request.auth = Auth::AwsV4(AwsV4Auth {
        access_key_id: "AKIA".into(),
        secret_access_key: "secret".into(),
        session_token: String::new(),
        region: "eu-west-1".into(),
        service: "s3".into(),
        profile_name: String::new(),
    });
    for &target in Target::ALL {
        if target == Target::Curl {
            continue;
        }
        let output = generate(&request, target).unwrap();
        assert!(
            output.contains("AWS Signature Version 4") && output.contains("eu-west-1"),
            "{target:?} missing AWS note: {output}"
        );
    }
}
