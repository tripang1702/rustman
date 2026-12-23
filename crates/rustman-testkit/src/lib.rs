//! Deterministic fixtures for Rustman's tests: domain builders with fixed ids
//! and timestamps (so their serialized form can be compared byte-for-byte
//! against golden files), JSON comparison helpers and self-cleaning temp dirs.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rustman_core::domain::collection::{Collection, SavedRequest};
use rustman_core::domain::environment::{AppEnvironment, EnvVariable};
use rustman_core::domain::group::{ImportedCollection, ImportedGroup};
use rustman_core::domain::history::HistoryEntry;
use rustman_core::domain::request::{
    ApiKeyLocation, AuthType, BodyType, FormField, FormFieldType, HttpMethod, KeyValue,
    OAuth2Grant, TokenPlacement,
};
use serde_json::Value;

/// A fresh directory under the system temp dir, removed on drop, so a test
/// that panics halfway still cleans up. Tests never touch the user's real
/// data directory.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("rustman-test-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            eprintln!("could not remove temp dir {}: {e}", self.0.display());
        }
    }
}

// ── JSON ──────────────────────────────────────────────────────────────────────

/// Parse JSON text the way it would be read back from disk.
pub fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| {
        let head: String = text.chars().take(80).collect();
        panic!("not valid JSON ({e}): {head}")
    })
}

/// `value` as the real serializer writes it, parsed back. Going through the
/// text (not `serde_json::to_value`) matters: an `f32` such as `0.1` only
/// compares equal once it has been printed and re-read.
pub fn as_written<T: serde::Serialize>(value: &T) -> Value {
    json(&serde_json::to_string(value).expect("serializes"))
}

/// Assert two JSON documents are equal, naming the first place they differ.
pub fn assert_json_eq(what: &str, expected: &Value, actual: &Value) {
    if let Some((at, want, got)) = first_difference(expected, actual) {
        panic!("{what}: JSON differs at {at}:\n  expected: {want}\n  actual:   {got}");
    }
}

/// The JSON pointer and both values at the first place `a` and `b` differ.
pub fn first_difference(a: &Value, b: &Value) -> Option<(String, String, String)> {
    difference_at("", a, b)
}

fn difference_at(at: &str, a: &Value, b: &Value) -> Option<(String, String, String)> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, va) in x {
                let here = format!("{at}/{k}");
                match y.get(k) {
                    Some(vb) => {
                        if let Some(d) = difference_at(&here, va, vb) {
                            return Some(d);
                        }
                    }
                    None => return Some((here, va.to_string(), "(missing)".into())),
                }
            }
            y.keys()
                .find(|k| !x.contains_key(*k))
                .map(|k| (format!("{at}/{k}"), "(missing)".into(), y[k].to_string()))
        }
        (Value::Array(x), Value::Array(y)) => {
            for (i, (va, vb)) in x.iter().zip(y).enumerate() {
                if let Some(d) = difference_at(&format!("{at}/{i}"), va, vb) {
                    return Some(d);
                }
            }
            (x.len() != y.len()).then(|| {
                (
                    format!("{at} (array length)"),
                    x.len().to_string(),
                    y.len().to_string(),
                )
            })
        }
        _ => (a != b).then(|| (at.to_owned(), a.to_string(), b.to_string())),
    }
}

// ── HTTP ──────────────────────────────────────────────────────────────────────

/// Answers one request on a free local port with `response`, a raw HTTP
/// response, returning the URL to send to and a handle that yields the raw
/// request. Join it only once a response arrived, so it can't wait forever.
pub fn serve_once(response: impl Into<Vec<u8>>) -> (String, JoinHandle<String>) {
    let response = response.into();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local port");
    let url = format!("http://{}", listener.local_addr().expect("local address"));
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("a client connects");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("set a read timeout");
        let mut raw = Vec::new();
        let mut buf = [0; 4096];
        while !is_whole_request(&raw) {
            let n = stream.read(&mut buf).expect("read the request");
            assert!(n > 0, "the client closed before sending the whole request");
            raw.extend_from_slice(&buf[..n]);
        }
        stream.write_all(&response).expect("write the response");
        String::from_utf8_lossy(&raw).into_owned()
    });
    (url, server)
}

fn is_whole_request(raw: &[u8]) -> bool {
    let text = String::from_utf8_lossy(raw);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let length = head
        .lines()
        .find_map(|line| {
            let line = line.to_ascii_lowercase();
            line.strip_prefix("content-length:")
                .map(|v| v.trim().parse().unwrap_or(0))
        })
        .unwrap_or(0);
    body.len() >= length
}

// ── Exhaustive variant lists ──────────────────────────────────────────────────
//
// The `match`es are there so adding a variant fails to compile until the
// fixtures cover it too.

pub fn every_auth_type() -> Vec<AuthType> {
    let all = [
        AuthType::None,
        AuthType::Inherit,
        AuthType::Basic,
        AuthType::Bearer,
        AuthType::ApiKey,
        AuthType::JwtUser,
        AuthType::Cookie,
        AuthType::Wsse,
        AuthType::OAuth2,
        AuthType::AwsV4,
        AuthType::Digest,
        AuthType::Ntlm,
    ];
    for a in &all {
        match a {
            AuthType::None
            | AuthType::Inherit
            | AuthType::Basic
            | AuthType::Bearer
            | AuthType::ApiKey
            | AuthType::JwtUser
            | AuthType::Cookie
            | AuthType::Wsse
            | AuthType::OAuth2
            | AuthType::AwsV4
            | AuthType::Digest
            | AuthType::Ntlm => {}
        }
    }
    all.to_vec()
}

pub fn every_body_type() -> Vec<BodyType> {
    let all = [
        BodyType::None,
        BodyType::Json,
        BodyType::Xml,
        BodyType::Text,
        BodyType::FormData,
        BodyType::FormUrlEncoded,
        BodyType::GraphQL,
    ];
    for b in &all {
        match b {
            BodyType::None
            | BodyType::Json
            | BodyType::Xml
            | BodyType::Text
            | BodyType::FormData
            | BodyType::FormUrlEncoded
            | BodyType::GraphQL => {}
        }
    }
    all.to_vec()
}

// ── Builders ──────────────────────────────────────────────────────────────────

pub const COLLECTION_ID: &str = "col-storefront";

pub fn kv(id: &str, key: &str, value: &str, enabled: bool) -> KeyValue {
    KeyValue {
        id: id.into(),
        key: key.into(),
        value: value.into(),
        enabled,
    }
}

/// A request with every field empty or default, under fixed ids.
pub fn blank_request(id: &str, name: &str) -> SavedRequest {
    SavedRequest {
        id: id.into(),
        collection_id: COLLECTION_ID.into(),
        group_id: None,
        sort_order: 0,
        name: name.into(),
        description: String::new(),
        method: HttpMethod::Get,
        url: String::new(),
        headers: Vec::new(),
        params: Vec::new(),
        body: String::new(),
        body_type: BodyType::None,
        graphql_variables: String::new(),
        graphql_operation: String::new(),
        auth_type: AuthType::None,
        bearer_token: String::new(),
        basic_user: String::new(),
        basic_pass: String::new(),
        api_key_name: String::new(),
        api_key_value: String::new(),
        api_key_location: ApiKeyLocation::Header,
        form_data_fields: Vec::new(),
        cookie_string: String::new(),
        cookies: Vec::new(),
        jwt_secret: String::new(),
        jwt_subject: String::new(),
        jwt_algo: "HS256".into(),
        wsse_username: String::new(),
        wsse_password: String::new(),
        oauth2_grant: OAuth2Grant::ClientCredentials,
        oauth2_authorization_url: String::new(),
        oauth2_access_token_url: String::new(),
        oauth2_refresh_token_url: String::new(),
        oauth2_client_id: String::new(),
        oauth2_client_secret: String::new(),
        oauth2_scope: String::new(),
        oauth2_username: String::new(),
        oauth2_password: String::new(),
        oauth2_redirect_uri: String::new(),
        oauth2_token_id: String::new(),
        oauth2_token_placement: TokenPlacement::Header,
        oauth2_token_prefix: String::new(),
        oauth2_token_param: String::new(),
        oauth2_auto_fetch: false,
        oauth2_auto_refresh: false,
        oauth2_access_token: String::new(),
        oauth2_refresh_token: String::new(),
        oauth2_expires_at: 0,
        oauth2_extra_params: Vec::new(),
        aws_access_key_id: String::new(),
        aws_secret_access_key: String::new(),
        aws_session_token: String::new(),
        aws_region: String::new(),
        aws_service: String::new(),
        aws_profile_name: String::new(),
        digest_username: String::new(),
        digest_password: String::new(),
        ntlm_username: String::new(),
        ntlm_password: String::new(),
        ntlm_domain: String::new(),
        pre_request_script: String::new(),
        post_response_script: String::new(),
        test_script: String::new(),
        timeout_ms: None,
        follow_redirects: None,
        max_redirects: None,
        encode_url: None,
        accept_invalid_certs: None,
        request_vars: Vec::new(),
        tags: Vec::new(),
        examples: Vec::new(),
    }
}

pub fn form_fields() -> Vec<FormField> {
    vec![
        FormField {
            id: "ff-text".into(),
            key: "caption".into(),
            value: "Front view".into(),
            field_type: FormFieldType::Text,
            enabled: true,
            file_name: None,
            file_data: None,
            mime_type: None,
        },
        FormField {
            id: "ff-file".into(),
            key: "image".into(),
            value: String::new(),
            field_type: FormFieldType::File,
            enabled: false,
            file_name: Some("front.png".into()),
            // base64 of "hello world": file uploads live inside the model.
            file_data: Some("aGVsbG8gd29ybGQ=".into()),
            mime_type: Some("image/png".into()),
        },
    ]
}

/// One request with every field set to a non-default value. (`jwt_algo`
/// keeps `HS256`: it is the only value the app accepts.)
pub fn full_saved_request() -> SavedRequest {
    SavedRequest {
        id: "req-full".into(),
        collection_id: COLLECTION_ID.into(),
        group_id: Some("grp-products".into()),
        sort_order: 7,
        name: "Update product (every field)".into(),
        description: String::new(),
        method: HttpMethod::Patch,
        url: "{{base_url}}/products/42?expand=variants&trace=on".into(),
        headers: vec![
            kv("h-ct", "Content-Type", "application/json", true),
            kv("h-debug", "X-Debug", "1", false),
        ],
        params: vec![
            kv("p-expand", "expand", "variants", true),
            kv("p-trace", "trace", "on", true),
            kv("p-draft", "draft", "true", false),
        ],
        body: "query Product($id: ID!) { product(id: $id) { id name } }".into(),
        body_type: BodyType::GraphQL,
        graphql_variables: "{\n  \"id\": \"42\"\n}".into(),
        graphql_operation: String::new(),
        auth_type: AuthType::JwtUser,
        bearer_token: "bearer-token-123".into(),
        basic_user: "alice".into(),
        basic_pass: "s3cret: with spaces".into(),
        api_key_name: "X-Api-Key".into(),
        api_key_value: "key-456".into(),
        api_key_location: ApiKeyLocation::Query,
        form_data_fields: form_fields(),
        cookie_string: "session=abc; theme=dark".into(),
        cookies: vec![
            kv("c-session", "session", "abc", true),
            kv("c-theme", "theme", "dark", false),
        ],
        jwt_secret: "jwt-signing-secret".into(),
        jwt_subject: "user-42".into(),
        jwt_algo: "HS256".into(),
        wsse_username: String::new(),
        wsse_password: String::new(),
        oauth2_grant: OAuth2Grant::ClientCredentials,
        oauth2_authorization_url: String::new(),
        oauth2_access_token_url: String::new(),
        oauth2_refresh_token_url: String::new(),
        oauth2_client_id: String::new(),
        oauth2_client_secret: String::new(),
        oauth2_scope: String::new(),
        oauth2_username: String::new(),
        oauth2_password: String::new(),
        oauth2_redirect_uri: String::new(),
        oauth2_token_id: String::new(),
        oauth2_token_placement: TokenPlacement::Header,
        oauth2_token_prefix: String::new(),
        oauth2_token_param: String::new(),
        oauth2_auto_fetch: false,
        oauth2_auto_refresh: false,
        oauth2_access_token: String::new(),
        oauth2_refresh_token: String::new(),
        oauth2_expires_at: 0,
        oauth2_extra_params: Vec::new(),
        aws_access_key_id: String::new(),
        aws_secret_access_key: String::new(),
        aws_session_token: String::new(),
        aws_region: String::new(),
        aws_service: String::new(),
        aws_profile_name: String::new(),
        digest_username: String::new(),
        digest_password: String::new(),
        ntlm_username: String::new(),
        ntlm_password: String::new(),
        ntlm_domain: String::new(),
        pre_request_script: "env.set(\"started\", now())\n".into(),
        post_response_script: "print(\"after\")\n".into(),
        test_script: "test(\"ok\", status == 200)\n".into(),
        timeout_ms: None,
        follow_redirects: None,
        max_redirects: None,
        encode_url: None,
        accept_invalid_certs: None,
        request_vars: Vec::new(),
        tags: Vec::new(),
        examples: Vec::new(),
    }
}

/// Requests covering every HTTP method, auth type, body type and both
/// API-key locations, each with the fields its kind uses.
pub fn request_variants() -> Vec<SavedRequest> {
    let mut none = blank_request("req-get", "List products");
    none.url = "{{base_url}}/products?page=1".into();
    none.params = vec![kv("p-page", "page", "1", true)];

    let mut basic = blank_request("req-post", "Create product");
    basic.method = HttpMethod::Post;
    basic.url = "{{base_url}}/products".into();
    basic.auth_type = AuthType::Basic;
    basic.basic_user = "admin".into();
    basic.basic_pass = "hunter2".into();
    basic.body_type = BodyType::Json;
    basic.body = "{\n  \"name\": \"Lamp\",\n  \"price\": 12.5\n}".into();
    basic.headers = vec![kv("h-ct", "Content-Type", "application/json", true)];

    let mut bearer = blank_request("req-put", "Replace description");
    bearer.method = HttpMethod::Put;
    bearer.url = "{{base_url}}/products/1/description".into();
    bearer.auth_type = AuthType::Bearer;
    bearer.bearer_token = "{{token}}".into();
    bearer.body_type = BodyType::Text;
    bearer.body = "Plain text, with \"quotes\" and a\nnewline.".into();

    let mut api_key_header = blank_request("req-patch", "Upload image");
    api_key_header.method = HttpMethod::Patch;
    api_key_header.url = "{{base_url}}/products/1/image".into();
    api_key_header.auth_type = AuthType::ApiKey;
    api_key_header.api_key_name = "X-Api-Key".into();
    api_key_header.api_key_value = "abc123".into();
    api_key_header.api_key_location = ApiKeyLocation::Header;
    api_key_header.body_type = BodyType::FormData;
    api_key_header.form_data_fields = form_fields();

    let mut jwt = blank_request("req-delete", "Delete product");
    jwt.method = HttpMethod::Delete;
    jwt.url = "{{base_url}}/products/1".into();
    jwt.auth_type = AuthType::JwtUser;
    jwt.jwt_secret = "secret".into();
    jwt.jwt_subject = "admin".into();
    jwt.body_type = BodyType::GraphQL;
    jwt.body = "mutation { deleteProduct(id: 1) }".into();
    jwt.graphql_variables = "{\"dryRun\": true}".into();

    let mut inherit = blank_request("req-inherit", "List with collection auth");
    inherit.url = "{{base_url}}/me".into();
    inherit.auth_type = AuthType::Inherit;

    let mut wsse = blank_request("req-wsse", "WSSE login");
    wsse.url = "{{base_url}}/wsse".into();
    wsse.auth_type = AuthType::Wsse;
    wsse.wsse_username = "wsse-user".into();
    wsse.wsse_password = "wsse-pass".into();

    let oauth2 = oauth2_variant();
    let aws = aws_variant();
    let digest = digest_variant();
    let ntlm = ntlm_variant();

    let mut cookie = blank_request("req-head", "Check session");
    cookie.method = HttpMethod::Head;
    cookie.url = "{{base_url}}/session".into();
    cookie.auth_type = AuthType::Cookie;
    cookie.cookie_string = "sid=xyz".into();
    cookie.cookies = vec![kv("c-sid", "sid", "xyz", true)];

    let mut api_key_query = blank_request("req-options", "CORS preflight");
    api_key_query.method = HttpMethod::Options;
    api_key_query.url = "{{base_url}}/products".into();
    api_key_query.auth_type = AuthType::ApiKey;
    api_key_query.api_key_name = "api_key".into();
    api_key_query.api_key_value = "q-789".into();
    api_key_query.api_key_location = ApiKeyLocation::Query;
    api_key_query.body_type = BodyType::Json;
    api_key_query.body = "{}".into();

    let xml = xml_variant();
    let form_urlencoded = form_urlencoded_variant();

    let mut out = vec![
        none,
        basic,
        bearer,
        api_key_header,
        jwt,
        cookie,
        api_key_query,
        inherit,
        wsse,
        oauth2,
        aws,
        digest,
        ntlm,
        xml,
        form_urlencoded,
    ];
    for (i, r) in out.iter_mut().enumerate() {
        r.sort_order = i64::try_from(i).expect("a handful of variants");
    }
    out
}

fn oauth2_variant() -> SavedRequest {
    let mut oauth2 = blank_request("req-oauth2", "OAuth 2.0 login");
    oauth2.method = HttpMethod::Post;
    oauth2.url = "{{base_url}}/oauth/resource".into();
    oauth2.auth_type = AuthType::OAuth2;
    oauth2.oauth2_grant = OAuth2Grant::Password;
    oauth2.oauth2_authorization_url = "https://auth.example.com/authorize".into();
    oauth2.oauth2_access_token_url = "https://auth.example.com/token".into();
    oauth2.oauth2_refresh_token_url = "https://auth.example.com/refresh".into();
    oauth2.oauth2_client_id = "client-id".into();
    oauth2.oauth2_client_secret = "client-secret".into();
    oauth2.oauth2_scope = "read write".into();
    oauth2.oauth2_username = "oauth-user".into();
    oauth2.oauth2_password = "oauth-pass".into();
    oauth2.oauth2_redirect_uri = "http://localhost/callback".into();
    oauth2.oauth2_token_id = "tok".into();
    oauth2.oauth2_token_placement = TokenPlacement::Url;
    oauth2.oauth2_token_prefix = "Token".into();
    oauth2.oauth2_token_param = "token".into();
    oauth2.oauth2_auto_fetch = true;
    oauth2.oauth2_auto_refresh = true;
    oauth2.oauth2_access_token = "access-token".into();
    oauth2.oauth2_refresh_token = "refresh-token".into();
    oauth2.oauth2_expires_at = 1_785_000_000_000;
    oauth2.oauth2_extra_params = vec![kv("op-audience", "audience", "storefront", true)];
    oauth2.body_type = BodyType::Json;
    oauth2.body = "{}".into();
    oauth2
}

fn aws_variant() -> SavedRequest {
    let mut aws = blank_request("req-awsv4", "AWS signed request");
    aws.method = HttpMethod::Post;
    aws.url = "{{base_url}}/aws/resource".into();
    aws.auth_type = AuthType::AwsV4;
    aws.aws_access_key_id = "AKIAIOSFODNN7EXAMPLE".into();
    aws.aws_secret_access_key = "aws-secret-key".into();
    aws.aws_session_token = "aws-session-token".into();
    aws.aws_region = "us-east-1".into();
    aws.aws_service = "execute-api".into();
    aws.aws_profile_name = "dev".into();
    aws
}

fn xml_variant() -> SavedRequest {
    let mut xml = blank_request("req-xml", "Submit XML order");
    xml.method = HttpMethod::Post;
    xml.url = "{{base_url}}/orders.xml".into();
    xml.body_type = BodyType::Xml;
    xml.body = "<?xml version=\"1.0\"?>\n<order><id>1</id></order>".into();
    xml
}

fn form_urlencoded_variant() -> SavedRequest {
    let mut form = blank_request("req-form-urlencoded", "Login form");
    form.method = HttpMethod::Post;
    form.url = "{{base_url}}/login".into();
    form.body_type = BodyType::FormUrlEncoded;
    let field = |id: &str, key: &str, value: &str, enabled: bool| FormField {
        id: id.into(),
        key: key.into(),
        value: value.into(),
        field_type: FormFieldType::Text,
        enabled,
        file_name: None,
        file_data: None,
        mime_type: None,
    };
    form.form_data_fields = vec![
        field("ff-user", "user", "rustman", true),
        field("ff-remember", "remember", "on", false),
    ];
    form
}

fn digest_variant() -> SavedRequest {
    let mut digest = blank_request("req-digest", "Digest login");
    digest.url = "{{base_url}}/digest".into();
    digest.auth_type = AuthType::Digest;
    digest.digest_username = "digest-user".into();
    digest.digest_password = "digest-pass".into();
    digest
}

fn ntlm_variant() -> SavedRequest {
    let mut ntlm = blank_request("req-ntlm", "NTLM login");
    ntlm.url = "{{base_url}}/ntlm".into();
    ntlm.auth_type = AuthType::Ntlm;
    ntlm.ntlm_username = "ntlm-user".into();
    ntlm.ntlm_password = "ntlm-pass".into();
    ntlm.ntlm_domain = "CORP".into();
    ntlm
}

fn variant(id: &str) -> SavedRequest {
    request_variants()
        .into_iter()
        .find(|r| r.id == id)
        .expect("known variant id")
}

/// A collection with root requests, a nested folder (Catalog → Products) and
/// an empty folder: the shape `app::tree::collection_from_state` produces,
/// where every request inside a folder carries that folder's `group_id`.
pub fn sample_collection() -> ImportedCollection {
    let mut catalog_req = variant("req-post");
    catalog_req.group_id = Some("grp-catalog".into());
    catalog_req.sort_order = 0;

    let mut full = full_saved_request();
    full.group_id = Some("grp-products".into());
    full.sort_order = 0;
    let mut upload = variant("req-patch");
    upload.group_id = Some("grp-products".into());
    upload.sort_order = 1;

    let mut root_first = variant("req-get");
    root_first.sort_order = 0;
    let mut root_second = variant("req-put");
    root_second.sort_order = 1;

    ImportedCollection {
        collection: Collection {
            id: COLLECTION_ID.into(),
            name: "Storefront API".into(),
            description: String::new(),
            created_at: 1_785_000_000_000,
            source: None,
            variables: Vec::new(),
            settings: None,
            tags: Vec::new(),
        },
        requests: vec![root_first, root_second],
        groups: vec![
            ImportedGroup {
                id: "grp-catalog".into(),
                parent_id: COLLECTION_ID.into(),
                parent_is_collection: true,
                name: "Catalog".into(),
                description: String::new(),
                sort_order: 0,
                requests: vec![catalog_req],
                variables: Vec::new(),
                auth: None,
                tags: Vec::new(),
                scripts: Default::default(),
                groups: vec![ImportedGroup {
                    id: "grp-products".into(),
                    parent_id: "grp-catalog".into(),
                    parent_is_collection: false,
                    name: "Products".into(),
                    description: String::new(),
                    sort_order: 0,
                    requests: vec![full, upload],
                    groups: Vec::new(),
                    variables: Vec::new(),
                    auth: None,
                    tags: Vec::new(),
                    scripts: Default::default(),
                }],
            },
            ImportedGroup {
                id: "grp-empty".into(),
                parent_id: COLLECTION_ID.into(),
                parent_is_collection: true,
                name: "Empty folder".into(),
                description: String::new(),
                sort_order: 1,
                requests: Vec::new(),
                groups: Vec::new(),
                variables: Vec::new(),
                auth: None,
                tags: Vec::new(),
                scripts: Default::default(),
            },
        ],
    }
}

/// A second, flat collection, for the "export all" shape.
pub fn second_collection() -> ImportedCollection {
    let mut req = variant("req-head");
    req.collection_id = "col-auth".into();
    ImportedCollection {
        collection: Collection {
            id: "col-auth".into(),
            name: "Auth service".into(),
            description: String::new(),
            created_at: 1_785_000_100_000,
            source: None,
            variables: Vec::new(),
            settings: None,
            tags: Vec::new(),
        },
        requests: vec![req],
        groups: Vec::new(),
    }
}

pub const GLOBAL_PRE_REQUEST_SCRIPT: &str = "env.set(\"run_id\", uuid())\n";
pub const GLOBAL_TEST_SCRIPT: &str = "test(\"fast\", duration < 2000)\n";

pub fn environments() -> Vec<AppEnvironment> {
    // Fixed ids so the environment golden is stable across runs.
    let vars = |env: &str, pairs: &[(&str, &str)]| -> Vec<EnvVariable> {
        pairs
            .iter()
            .enumerate()
            .map(|(i, (k, v))| EnvVariable {
                id: format!("{env}-v{i}"),
                ..EnvVariable::new((*k).to_owned(), (*v).to_owned())
            })
            .collect()
    };
    vec![
        AppEnvironment {
            id: "env-dev".into(),
            name: "Development".into(),
            variables: vars(
                "env-dev",
                &[
                    ("base_url", "http://localhost:8080"),
                    ("token", "dev-token"),
                ],
            ),
            is_active: false,
            color: None,
            parent_id: None,
        },
        AppEnvironment {
            id: "env-prod".into(),
            name: "Production".into(),
            variables: vars(
                "env-prod",
                &[
                    ("base_url", "https://api.example.com"),
                    ("token", "{{vault_token}}"),
                    ("empty", ""),
                ],
            ),
            is_active: true,
            color: None,
            parent_id: None,
        },
    ]
}

pub fn history_entry() -> HistoryEntry {
    // A sent request is stored without its group placement.
    let mut request = variant("req-post");
    request.id = "hist-req".into();
    request.url = "https://api.example.com/products".into();
    HistoryEntry {
        id: "hist-1".into(),
        timestamp: 1_785_000_200_000,
        method: "POST".into(),
        url: request.url.clone(),
        status: 201,
        duration_ms: 87,
        request,
        omitted: Vec::new(),
    }
}
