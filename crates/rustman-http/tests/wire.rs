//! What actually goes over the wire. Each test sends to a one-shot server on
//! a free local port that records the raw request.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose};
use rustman_core::domain::collection::SavedRequest;
use rustman_core::domain::model::Auth;
use rustman_core::domain::proxy::{ProxyEndpoint, ResolvedProxy};
use rustman_core::domain::request::{
    ApiKeyLocation, AuthType, BodyType, FormField, FormFieldType, HttpMethod, KeyValue,
    OAuth2Grant, TokenPlacement,
};
use rustman_core::domain::response::{HttpResponse, Redirect};
use rustman_core::run::{Runner, SendOptions};
use rustman_http::{
    ClientPool, ReqwestTransport, TlsOptions, build_client_with, exchange_authorization_code,
};

struct Captured {
    head: String,
    body: Vec<u8>,
}

impl Captured {
    fn header(&self, name: &str) -> Vec<&str> {
        self.head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(k, _)| k.trim().eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim())
            .collect()
    }

    fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The request line's target, e.g. `/a?q=1`.
    fn target(&self) -> &str {
        self.head.split(' ').nth(1).unwrap_or_default()
    }
}

/// How long the test server waits for the client before giving up, so a
/// broken client fails the test instead of hanging the suite.
const SERVER_PATIENCE: Duration = Duration::from_secs(10);

/// Serves one request with `response`, returning the URL to send to and a
/// handle that yields what the client sent.
fn serve_once(response: Vec<u8>) -> (String, JoinHandle<Captured>) {
    let (url, handle) = serve(vec![response]);
    (url, thread::spawn(move || handle.join().unwrap().remove(0)))
}

/// Serves one request per response, in order, on one address.
fn serve(responses: Vec<Vec<u8>>) -> (String, JoinHandle<Vec<Captured>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        responses
            .into_iter()
            .map(|response| answer(&listener, &response))
            .collect()
    });
    (url, handle)
}

fn answer(listener: &TcpListener, response: &[u8]) -> Captured {
    let mut stream = accept_within(listener, SERVER_PATIENCE);
    stream.set_read_timeout(Some(SERVER_PATIENCE)).unwrap();
    let captured = read_request(&mut stream);
    stream.write_all(response).unwrap();
    captured
}

fn read_request(stream: &mut TcpStream) -> Captured {
    let mut raw = Vec::new();
    let mut buf = [0; 8192];
    let head_end = loop {
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0, "the client closed before sending a request head");
        raw.extend_from_slice(&buf[..n]);
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let length = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    while raw.len() < head_end + length {
        let n = stream.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let end = raw.len().min(head_end + length);
    Captured {
        head,
        body: raw[head_end..end].to_vec(),
    }
}

/// Serves several requests on one keep-alive connection, so a handshake that
/// depends on connection state (NTLM) only passes if the client reuses it.
fn serve_on_one_connection(responses: Vec<Vec<u8>>) -> (String, JoinHandle<Vec<Captured>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let mut stream = accept_within(&listener, SERVER_PATIENCE);
        stream.set_read_timeout(Some(SERVER_PATIENCE)).unwrap();
        responses
            .into_iter()
            .map(|response| {
                let captured = read_request(&mut stream);
                stream.write_all(&response).unwrap();
                captured
            })
            .collect()
    });
    (url, handle)
}

fn accept_within(listener: &TcpListener, patience: Duration) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + patience;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                return stream;
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("no request arrived: {e}"),
        }
    }
}

fn ok() -> Vec<u8> {
    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec()
}

fn post(url: String, body_type: BodyType) -> SavedRequest {
    let mut req = SavedRequest::new_in(String::new(), "test".to_owned());
    req.method = HttpMethod::Post;
    req.url = url;
    req.body_type = body_type;
    req
}

fn field(key: &str, value: &str) -> FormField {
    FormField {
        id: key.to_owned(),
        key: key.to_owned(),
        value: value.to_owned(),
        field_type: FormFieldType::Text,
        enabled: true,
        file_name: None,
        file_data: None,
        mime_type: None,
    }
}

fn file(key: &str, name: &str, bytes: &[u8], mime: &str) -> FormField {
    FormField {
        field_type: FormFieldType::File,
        file_name: Some(name.to_owned()),
        file_data: Some(general_purpose::STANDARD.encode(bytes)),
        mime_type: Some(mime.to_owned()),
        ..field(key, "")
    }
}

async fn send(req: &SavedRequest) -> HttpResponse {
    let transport = ReqwestTransport::new(build_client_with(TlsOptions::default()).unwrap());
    let options = SendOptions {
        timeout: Duration::from_secs(5),
        ..SendOptions::default()
    };
    HttpResponse::from(
        Runner::new(transport, options)
            .execute(req.resolve(None))
            .await,
    )
}

/// Sends `req` the way the app does: the runner's defaults, with the
/// request's own per-request settings on top.
async fn send_with(req: &SavedRequest) -> HttpResponse {
    let transport = ReqwestTransport::new(build_client_with(TlsOptions::default()).unwrap());
    let base = SendOptions {
        timeout: Duration::from_secs(5),
        ..SendOptions::default()
    };
    let options = rustman_core::run::request_options(base, &req.clone().into());
    HttpResponse::from(
        Runner::new(transport, options)
            .execute(req.resolve(None))
            .await,
    )
}

/// Sends `req` and asserts it went through, before anyone joins the server.
async fn send_to_test_server(req: &SavedRequest) -> HttpResponse {
    let response = send(req).await;
    assert_eq!(response.error, None);
    response
}

fn redirect(status: &str, location: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )
    .into_bytes()
}

/// A GET carrying a bearer token and an API key row.
fn credentialed(url: String) -> SavedRequest {
    let mut req = post(url, BodyType::None);
    req.method = HttpMethod::Get;
    req.auth_type = AuthType::Bearer;
    "secret".clone_into(&mut req.bearer_token);
    req.headers = vec![KeyValue {
        id: "1".to_owned(),
        key: "X-Api-Key".to_owned(),
        value: "k".to_owned(),
        enabled: true,
    }];
    req
}

#[tokio::test]
async fn a_redirect_to_another_host_carries_none_of_the_request_s_headers() {
    let (landing, landed) = serve_once(ok());
    let (start, first) = serve_once(redirect("302 Found", &format!("{landing}/landing")));

    let response = send_to_test_server(&credentialed(start)).await;

    let first = first.join().unwrap();
    assert_eq!(first.header("x-api-key"), ["k"]);
    assert_eq!(first.header("authorization"), ["Bearer secret"]);
    let landed = landed.join().unwrap();
    assert!(landed.head.starts_with("GET /landing "), "{}", landed.head);
    assert!(landed.header("x-api-key").is_empty(), "{}", landed.head);
    assert!(landed.header("authorization").is_empty(), "{}", landed.head);
    assert_eq!(response.status, 200);
    assert_eq!(
        response.redirects,
        [Redirect {
            status: 302,
            to: format!("{landing}/landing")
        }]
    );
}

#[tokio::test]
async fn a_redirect_loop_stops_after_ten_hops_keeping_same_origin_headers() {
    let (url, server) = serve(vec![redirect("301 Moved Permanently", "/again"); 11]);

    let response = send(&credentialed(url)).await;

    assert_eq!(
        response.error.as_deref(),
        Some("Too many redirects (more than 10)")
    );
    let hops = server.join().unwrap();
    assert_eq!(
        hops[10].header("x-api-key"),
        ["k"],
        "the same origin keeps its headers"
    );
}

#[tokio::test]
async fn a_redirect_is_returned_as_is_when_the_request_does_not_follow_redirects() {
    let (url, server) = serve_once(redirect("302 Found", "/elsewhere"));
    let mut req = credentialed(url);
    req.follow_redirects = Some(false);

    let response = send_with(&req).await;

    assert_eq!(response.error, None);
    assert_eq!(response.status, 302);
    assert_eq!(
        response.headers.get("location").map(String::as_str),
        Some("/elsewhere")
    );
    assert!(response.redirects.is_empty());
    let wire = server.join().unwrap();
    assert_eq!(wire.header("authorization"), ["Bearer secret"]);
}

#[tokio::test]
async fn a_request_s_max_redirects_caps_the_hops() {
    // Two answers: the first redirect is followed, the second refused, so the
    // server stops after two requests.
    let (url, server) = serve(vec![
        redirect("301 Moved Permanently", "/loop"),
        redirect("301 Moved Permanently", "/loop"),
    ]);
    let mut req = credentialed(url);
    req.max_redirects = Some(1);

    let response = send_with(&req).await;

    assert_eq!(
        response.error.as_deref(),
        Some("Too many redirects (more than 1)")
    );
    assert_eq!(
        server.join().unwrap().len(),
        2,
        "one hop followed, the second refused"
    );
}

#[tokio::test]
async fn encode_url_percent_encodes_the_path_before_sending() {
    let (url, server) = serve_once(ok());
    let mut req = credentialed(format!("{url}/a b/c{{id}}/d"));
    req.encode_url = Some(true);

    send_to_test_server(&req).await;

    let wire = server.join().unwrap();
    assert_eq!(wire.target(), "/a%20b/c%7Bid%7D/d", "{}", wire.head);
}

#[tokio::test]
async fn without_encode_url_the_path_goes_out_as_written() {
    let (url, server) = serve_once(ok());
    let req = credentialed(format!("{url}/a%20b/c:d"));

    send_to_test_server(&req).await;

    let wire = server.join().unwrap();
    assert_eq!(wire.target(), "/a%20b/c:d", "{}", wire.head);
}

#[tokio::test]
async fn multipart_carries_text_and_file_parts() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/upload"), BodyType::FormData);
    req.form_data_fields = vec![
        field("name", "rustman"),
        file("avatar", "avatar.png", b"fake png bytes", "image/png"),
    ];

    send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    assert!(wire.header("content-type")[0].starts_with("multipart/form-data; boundary="));
    let body = wire.body_text();
    assert!(body.contains("name=\"name\"\r\n\r\nrustman\r\n"), "{body}");
    assert!(body.contains("filename=\"avatar.png\""), "{body}");
    assert!(
        body.contains("Content-Type: image/png\r\n\r\nfake png bytes"),
        "{body}"
    );
}

#[tokio::test]
async fn a_multipart_content_type_row_gives_way_to_the_form_s_own() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/upload"), BodyType::FormData);
    req.headers = vec![
        param("content-type", "Multipart/Form-Data"),
        param("X-Tag", "kept"),
    ];
    req.form_data_fields = vec![file("avatar", "avatar.png", b"png", "image/png")];

    send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    let types = wire.header("content-type");
    assert_eq!(types.len(), 1, "{}", wire.head);
    assert!(types[0].starts_with("multipart/form-data; boundary="));
    assert_eq!(wire.header("x-tag"), ["kept"]);
}

#[tokio::test]
async fn file_parts_keep_their_mime_type() {
    const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/upload"), BodyType::FormData);
    req.form_data_fields = vec![file("report", "report.xlsx", b"fake xlsx bytes", XLSX)];

    send_to_test_server(&req).await;
    let body = server.join().unwrap().body_text();
    assert!(body.contains(&format!("Content-Type: {XLSX}")), "{body}");
}

#[tokio::test]
async fn urlencoded_forms_send_text_fields_urlencoded() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/login"), BodyType::FormUrlEncoded);
    req.form_data_fields = vec![field("conta", "sync_dep_1"), field("modulo", "SYNC")];

    send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    assert_eq!(
        wire.header("content-type"),
        ["application/x-www-form-urlencoded"]
    );
    assert_eq!(wire.body_text(), "conta=sync_dep_1&modulo=SYNC");
}

#[tokio::test]
async fn multipart_forms_stay_multipart_without_files() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/upload"), BodyType::FormData);
    req.form_data_fields = vec![field("caption", "Front view")];

    send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    assert!(wire.header("content-type")[0].starts_with("multipart/form-data; boundary="));
    let body = wire.body_text();
    assert!(
        body.contains("name=\"caption\"\r\n\r\nFront view\r\n"),
        "{body}"
    );
}

#[tokio::test]
async fn json_comments_are_stripped_before_the_body_is_sent() {
    let (url, server) = serve_once(ok());
    let mut req = post(url, BodyType::Json);
    req.body =
        "{\n  // \"off\": true,\n  \"url\": \"https://x.io/a//b\", // note\n  \"on\": true\n}"
            .into();

    send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    assert_eq!(wire.header("content-type"), ["application/json"]);
    assert_eq!(
        wire.body_text(),
        "{\n  \n  \"url\": \"https://x.io/a//b\", \n  \"on\": true\n}"
    );
    assert!(serde_json::from_str::<serde_json::Value>(&wire.body_text()).is_ok());
}

#[tokio::test]
async fn xml_bodies_are_sent_as_application_xml() {
    let (url, server) = serve_once(ok());
    let mut req = post(url, BodyType::Xml);
    req.body = "<order><id>1</id></order>".into();

    send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    assert_eq!(wire.header("content-type"), ["application/xml"]);
    assert_eq!(wire.body_text(), "<order><id>1</id></order>");
}

#[tokio::test]
async fn text_bodies_are_sent_as_plain_text() {
    let (url, server) = serve_once(ok());
    let mut req = post(url, BodyType::Text);
    req.body = "hello".to_owned();

    send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    assert_eq!(wire.header("content-type"), ["text/plain"]);
    assert_eq!(wire.body_text(), "hello");
}

fn param(key: &str, value: &str) -> KeyValue {
    KeyValue {
        id: key.to_owned(),
        key: key.to_owned(),
        value: value.to_owned(),
        enabled: true,
    }
}

#[tokio::test]
async fn a_bare_flag_is_sent_without_an_equals_sign() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/a?stale=1#top"), BodyType::None);
    req.method = HttpMethod::Get;
    req.params = vec![param("debug", ""), param("", "v"), param("q", "a b")];
    req.auth_type = AuthType::ApiKey;
    "key".clone_into(&mut req.api_key_name);
    "k 1".clone_into(&mut req.api_key_value);
    req.api_key_location = ApiKeyLocation::Query;

    send_to_test_server(&req).await;
    assert_eq!(
        server.join().unwrap().target(),
        "/a?debug&=v&q=a%20b&key=k%201"
    );
}

#[tokio::test]
async fn params_are_sent_as_the_url_bar_writes_them() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/search"), BodyType::None);
    req.method = HttpMethod::Get;
    req.params = vec![
        param("q", "a b+c"),
        param("tag", "x&y=z#1"),
        param("note", "tab\there\n"),
    ];
    let shown = req.resolve(None).full_url();

    send_to_test_server(&req).await;
    let target = server.join().unwrap().target().to_owned();
    assert_eq!(
        target,
        "/search?q=a%20b%2Bc&tag=x%26y%3Dz%231&note=tab%09here%0A"
    );
    assert!(shown.ends_with(&target), "{shown} vs {target}");
}

#[tokio::test]
async fn a_url_without_params_gets_no_trailing_question_mark() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/plain"), BodyType::None);
    req.method = HttpMethod::Get;

    send_to_test_server(&req).await;
    assert_eq!(server.join().unwrap().target(), "/plain");
}

#[tokio::test]
async fn the_url_s_own_query_is_sent_as_written() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/a?x=1&flag#top"), BodyType::None);
    req.method = HttpMethod::Get;

    send_to_test_server(&req).await;
    assert_eq!(server.join().unwrap().target(), "/a?x=1&flag");
}

#[tokio::test]
async fn repeated_header_rows_are_all_sent() {
    let (url, server) = serve_once(ok());
    let mut req = post(url, BodyType::None);
    req.headers = ["a", "b"]
        .iter()
        .map(|v| KeyValue {
            id: (*v).to_owned(),
            key: "X-Tag".to_owned(),
            value: (*v).to_owned(),
            enabled: true,
        })
        .collect();

    send_to_test_server(&req).await;
    assert_eq!(server.join().unwrap().header("x-tag"), ["a", "b"]);
}

#[tokio::test]
async fn gzip_responses_are_decoded() {
    // gzip of `{"hello":"world"}`.
    const GZIPPED: [u8; 37] = [
        31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 171, 86, 202, 72, 205, 201, 201, 87, 178, 82, 42, 207,
        47, 202, 73, 81, 170, 5, 0, 209, 65, 9, 216, 17, 0, 0, 0,
    ];
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        GZIPPED.len()
    )
    .into_bytes();
    response.extend_from_slice(&GZIPPED);
    let (url, server) = serve_once(response);
    let mut req = post(url, BodyType::None);
    req.method = HttpMethod::Get;
    req.headers = vec![KeyValue {
        id: "1".to_owned(),
        key: "Accept-Encoding".to_owned(),
        value: "gzip, deflate, br, zstd".to_owned(),
        enabled: true,
    }];

    let response = send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    assert_eq!(wire.header("accept-encoding"), ["gzip, deflate, br, zstd"]);
    assert_eq!(response.body, r#"{"hello":"world"}"#);
    assert_eq!(response.body_size, 17);
    assert_eq!(response.headers["content-encoding"], "gzip");
    assert_eq!(response.headers["content-length"], "37");
}

#[tokio::test]
async fn every_decoded_encoding_is_asked_for_by_default() {
    let (url, server) = serve_once(ok());
    let mut req = post(url, BodyType::None);
    req.method = HttpMethod::Get;

    send_to_test_server(&req).await;
    assert_eq!(
        server.join().unwrap().header("accept-encoding"),
        ["zstd,gzip,deflate,br"]
    );
}

#[tokio::test]
async fn binary_bodies_are_kept_as_bytes() {
    let mut response =
        b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 4\r\nConnection: close\r\n\r\n"
            .to_vec();
    response.extend_from_slice(&[0x89, b'P', 0xff, 0x00]);
    let (url, server) = serve_once(response);
    let mut req = post(url, BodyType::None);
    req.method = HttpMethod::Get;

    let response = send_to_test_server(&req).await;
    server.join().unwrap();
    assert!(response.is_binary);
    assert!(response.body.is_empty());
    assert_eq!(response.body_size, 4);
    assert_eq!(
        response.binary_data.as_deref(),
        Some(&[0x89, b'P', 0xff, 0x00][..])
    );
    assert_eq!(response.headers["content-type"], "image/png");
}

fn ok_saying(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// With `HTTP_PROXY` set, requests go through the proxy, except to the
/// user's own machine: a proxy can't reach it, and browsers never send
/// loopback through one. The environment is set for a child run of this
/// test only, so no other test sees it.
#[tokio::test]
async fn loopback_skips_the_environment_s_proxy_and_other_hosts_use_it() {
    const CHILD: &str = "RUSTMAN_TEST_PROXY_CHILD";
    let get = |url: String| {
        let mut req = post(url, BodyType::None);
        req.method = HttpMethod::Get;
        req
    };
    if std::env::var_os(CHILD).is_some() {
        let (direct, server) = serve_once(ok_saying("direct"));
        let response = send(&get(format!("{direct}/local"))).await;
        assert_eq!(response.body, "direct", "{:?}", response.error);
        server.join().unwrap();
        let response = send(&get("http://proxied.invalid/remote".to_owned())).await;
        assert_eq!(response.body, "via proxy", "{:?}", response.error);
        let pool = ClientPool::new(TlsOptions::default());
        let transport = ReqwestTransport::pooled(pool);
        let options = SendOptions {
            proxy: ResolvedProxy::Off,
            ..fast_options()
        };
        let response = HttpResponse::from(
            Runner::new(transport, options)
                .execute(get("http://proxied.invalid/remote".to_owned()).resolve(None))
                .await,
        );
        assert!(
            response.error.is_some(),
            "Off must ignore HTTP_PROXY, not return the proxy's body: {:?}",
            response.body
        );
        return;
    }
    let (proxy, proxied) = serve_once(ok_saying("via proxy"));
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "loopback_skips_the_environment_s_proxy_and_other_hosts_use_it",
            "--exact",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("HTTP_PROXY", &proxy);
    for name in [
        "NO_PROXY",
        "no_proxy",
        "ALL_PROXY",
        "all_proxy",
        "http_proxy",
        "REQUEST_METHOD",
    ] {
        child.env_remove(name);
    }
    let output = child.output().unwrap();
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{report}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        report.contains("1 passed"),
        "the child ran no test: {report}"
    );
    assert_eq!(
        proxied.join().unwrap().target(),
        "http://proxied.invalid/remote"
    );
}

fn proxy_endpoint(url: &str) -> ProxyEndpoint {
    let host_port = url.strip_prefix("http://").unwrap();
    let (hostname, port) = host_port.rsplit_once(':').unwrap();
    ProxyEndpoint {
        protocol: "http".into(),
        hostname: hostname.into(),
        port: port.into(),
        username: "ada".into(),
        password: "secret".into(),
        auth_enabled: true,
        bypass_proxy: String::new(),
    }
}

fn get(url: String) -> SavedRequest {
    let mut req = post(url, BodyType::None);
    req.method = HttpMethod::Get;
    req
}

#[tokio::test]
async fn custom_proxy_sends_absolute_requests_with_auth_and_bypasses_loopback() {
    let (proxy, proxied) = serve_once(ok_saying("via proxy"));
    let endpoint = proxy_endpoint(&proxy);
    let pool = ClientPool::new(TlsOptions::default());
    let options = SendOptions {
        timeout: Duration::from_secs(5),
        proxy: ResolvedProxy::Custom(endpoint.clone()),
        ..SendOptions::default()
    };
    let runner = Runner::new(ReqwestTransport::pooled(pool), options);
    let response = HttpResponse::from(
        runner
            .execute(get("http://upstream.invalid/remote?q=1".to_owned()).resolve(None))
            .await,
    );
    assert_eq!(response.body, "via proxy", "{:?}", response.error);
    let captured = proxied.join().unwrap();
    assert_eq!(
        captured.target(),
        "http://upstream.invalid/remote?q=1",
        "{}",
        captured.head
    );
    let expected = format!("Basic {}", general_purpose::STANDARD.encode("ada:secret"));
    assert_eq!(captured.header("proxy-authorization"), [expected.as_str()]);

    // Loopback always goes direct, even when a custom proxy is configured.
    let (direct, direct_server) = serve_once(ok_saying("direct"));
    let unreachable_proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut bypass_endpoint = endpoint;
    bypass_endpoint.port = unreachable_proxy.local_addr().unwrap().port().to_string();
    let options = SendOptions {
        timeout: Duration::from_secs(5),
        proxy: ResolvedProxy::Custom(bypass_endpoint),
        ..SendOptions::default()
    };
    let runner = Runner::new(
        ReqwestTransport::pooled(ClientPool::new(TlsOptions::default())),
        options,
    );
    let response = HttpResponse::from(runner.execute(get(direct).resolve(None)).await);
    assert_eq!(response.body, "direct", "{:?}", response.error);
    direct_server.join().unwrap();
    drop(unreachable_proxy);
}

#[tokio::test]
async fn an_invalid_custom_proxy_fails_before_sending() {
    let mut endpoint = proxy_endpoint("http://127.0.0.1:8080");
    endpoint.hostname.clear();
    let options = SendOptions {
        proxy: ResolvedProxy::Custom(endpoint),
        ..fast_options()
    };
    let runner = Runner::new(
        ReqwestTransport::pooled(ClientPool::new(TlsOptions::default())),
        options,
    );
    let response = HttpResponse::from(
        runner
            .execute(get("http://upstream.invalid/remote".to_owned()).resolve(None))
            .await,
    );
    let error = response.error.expect("invalid proxy must fail");
    assert!(error.contains("proxy hostname is empty"), "{error}");
}

// ── OAuth 2.0 and AWS SigV4 ──────────────────────────────────────────────────

fn oauth2_request(url: String) -> SavedRequest {
    let mut req = SavedRequest::new_in("c".into(), "oauth".into());
    req.method = HttpMethod::Get;
    req.url = url;
    req.auth_type = AuthType::OAuth2;
    req
}

fn fast_options() -> SendOptions {
    SendOptions {
        timeout: Duration::from_secs(5),
        ..SendOptions::default()
    }
}

#[tokio::test]
async fn oauth2_client_credentials_fetch_once_and_send_the_bearer_token() {
    let (url, server) = serve(vec![
        ok_saying(r#"{"access_token":"tok-1","token_type":"Bearer","expires_in":3600}"#),
        ok(),
        ok(),
    ]);
    let mut req = oauth2_request(format!("{url}/resource"));
    req.oauth2_access_token_url = format!("{url}/token");
    req.oauth2_client_id = "client-id".into();
    req.oauth2_client_secret = "client-secret".into();
    req.oauth2_scope = "read write".into();
    req.oauth2_auto_fetch = true;

    let transport = ReqwestTransport::new(build_client_with(TlsOptions::default()).unwrap());
    let runner = Runner::new(transport, fast_options());
    let first = HttpResponse::from(runner.execute(req.resolve(None)).await);
    let second = HttpResponse::from(runner.execute(req.resolve(None)).await);
    assert_eq!(first.error, None, "{:?}", first.error);
    assert_eq!(second.error, None, "{:?}", second.error);

    let calls = server.join().unwrap();
    assert_eq!(calls.len(), 3, "one token POST for two sends");
    assert!(
        calls[0].head.starts_with("POST /token "),
        "{}",
        calls[0].head
    );
    let form = calls[0].body_text();
    assert!(form.contains("grant_type=client_credentials"), "{form}");
    assert!(form.contains("client_id=client-id"), "{form}");
    assert!(form.contains("client_secret=client-secret"), "{form}");
    assert!(form.contains("scope=read+write"), "{form}");
    assert_eq!(calls[1].header("authorization"), ["Bearer tok-1"]);
    assert!(
        calls[1].head.starts_with("GET /resource "),
        "{}",
        calls[1].head
    );
    assert_eq!(calls[2].header("authorization"), ["Bearer tok-1"]);
}

#[tokio::test]
async fn oauth2_password_grant_posts_the_resource_owner_and_uses_the_token() {
    let (url, server) = serve(vec![ok_saying(r#"{"access_token":"pw-tok"}"#), ok()]);
    let mut req = oauth2_request(format!("{url}/resource"));
    req.oauth2_grant = OAuth2Grant::Password;
    req.oauth2_access_token_url = format!("{url}/token");
    req.oauth2_client_id = "client-id".into();
    req.oauth2_client_secret = "client-secret".into();
    req.oauth2_username = "alice".into();
    req.oauth2_password = "s3cret".into();
    req.oauth2_auto_fetch = true;

    let response = send(&req).await;
    assert_eq!(response.error, None, "{:?}", response.error);
    let calls = server.join().unwrap();
    assert!(
        calls[0].head.starts_with("POST /token "),
        "{}",
        calls[0].head
    );
    let form = calls[0].body_text();
    assert!(form.contains("grant_type=password"), "{form}");
    assert!(form.contains("username=alice"), "{form}");
    assert!(form.contains("password=s3cret"), "{form}");
    assert_eq!(calls[1].header("authorization"), ["Bearer pw-tok"]);
}

#[tokio::test]
async fn oauth2_auto_refresh_posts_the_refresh_token_and_uses_the_new_token() {
    let (url, server) = serve(vec![ok_saying(r#"{"access_token":"fresh-tok"}"#), ok()]);
    let mut req = oauth2_request(format!("{url}/resource"));
    req.oauth2_access_token_url = format!("{url}/token");
    req.oauth2_refresh_token_url = format!("{url}/refresh");
    req.oauth2_client_id = "client-id".into();
    req.oauth2_access_token = "expired-tok".into();
    req.oauth2_refresh_token = "refresh-tok".into();
    req.oauth2_expires_at = 1;
    req.oauth2_auto_refresh = true;
    req.oauth2_auto_fetch = false;

    let response = send(&req).await;
    assert_eq!(response.error, None, "{:?}", response.error);
    let calls = server.join().unwrap();
    assert!(
        calls[0].head.starts_with("POST /refresh "),
        "{}",
        calls[0].head
    );
    let form = calls[0].body_text();
    assert!(form.contains("grant_type=refresh_token"), "{form}");
    assert!(form.contains("refresh_token=refresh-tok"), "{form}");
    assert_eq!(calls[1].header("authorization"), ["Bearer fresh-tok"]);
}

#[tokio::test]
async fn oauth2_query_placement_adds_the_configured_param_to_the_url() {
    let (url, server) = serve_once(ok());
    let mut req = oauth2_request(format!("{url}/search"));
    req.params = vec![KeyValue {
        id: "p".into(),
        key: "q".into(),
        value: "1".into(),
        enabled: true,
    }];
    req.oauth2_access_token = "tok value".into();
    req.oauth2_token_placement = TokenPlacement::Url;
    req.oauth2_token_param = "api_token".into();

    let response = send(&req).await;
    assert_eq!(response.error, None, "{:?}", response.error);
    let wire = server.join().unwrap();
    assert_eq!(wire.target(), "/search?q=1&api_token=tok%20value");
    assert!(wire.header("authorization").is_empty());
}

#[tokio::test]
async fn oauth2_authorization_code_is_refused_before_sending() {
    let req = {
        let mut req = oauth2_request("http://127.0.0.1:1/never".into());
        req.oauth2_grant = OAuth2Grant::AuthorizationCode;
        req.oauth2_access_token_url = "http://127.0.0.1:1/token".into();
        req.oauth2_auto_fetch = true;
        req
    };
    let response = send(&req).await;
    let error = response.error.expect("authorization code is not wired yet");
    assert!(error.contains("Authorization Code"), "{error}");
}

#[tokio::test]
async fn oauth2_authorization_code_exchange_posts_code_and_redirect_uri() {
    let (url, server) = serve_once(ok_saying(
        r#"{"access_token":"code-tok","refresh_token":"code-refresh","expires_in":3600}"#,
    ));
    let mut req = oauth2_request(format!("{url}/resource"));
    req.oauth2_grant = OAuth2Grant::AuthorizationCode;
    req.oauth2_access_token_url = format!("{url}/token");
    req.oauth2_client_id = "client-id".into();
    req.oauth2_client_secret = "client-secret".into();
    req.oauth2_extra_params = vec![KeyValue {
        id: "p".into(),
        key: "audience".into(),
        value: "storefront".into(),
        enabled: true,
    }];
    let Auth::OAuth2(auth) = req.resolve(None).auth else {
        panic!("oauth2 auth");
    };
    let client = build_client_with(TlsOptions::default()).unwrap();
    let token = exchange_authorization_code(
        &client,
        &auth,
        "auth-code",
        "http://127.0.0.1:9000/callback",
        1_000_000,
    )
    .await
    .unwrap();
    assert_eq!(token.access_token, "code-tok");
    assert_eq!(token.refresh_token, "code-refresh");
    assert_eq!(token.expires_at, 1_000_000 + 3_600_000);

    let call = server.join().unwrap();
    assert!(call.head.starts_with("POST /token "), "{}", call.head);
    let form = call.body_text();
    assert!(form.contains("grant_type=authorization_code"), "{form}");
    assert!(form.contains("code=auth-code"), "{form}");
    assert!(
        form.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A9000%2Fcallback"),
        "{form}"
    );
    assert!(form.contains("client_id=client-id"), "{form}");
    assert!(form.contains("client_secret=client-secret"), "{form}");
    assert!(form.contains("audience=storefront"), "{form}");
}

#[tokio::test]
async fn aws_sigv4_signs_the_final_request_with_a_fixed_clock() {
    let (url, server) = serve(vec![ok(), ok()]);
    let mut req = post(format!("{url}/a?b=2&a=1"), BodyType::Json);
    req.body = "{\"a\":1}".into();
    req.auth_type = AuthType::AwsV4;
    req.aws_access_key_id = "AKIDEXAMPLE".into();
    req.aws_secret_access_key = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into();
    req.aws_session_token = "session-token".into();
    req.aws_region = "us-east-1".into();
    req.aws_service = "execute-api".into();

    let client = build_client_with(TlsOptions::default()).unwrap();
    let options = SendOptions {
        timeout: Duration::from_secs(5),
        ..SendOptions::default()
    };
    let transport = ReqwestTransport::with_signing_time(client.clone(), 1_440_938_160);
    let runner = Runner::new(transport, options);
    let first = HttpResponse::from(runner.execute(req.resolve(None)).await);
    let second = HttpResponse::from(runner.execute(req.resolve(None)).await);
    assert_eq!(first.error, None, "{:?}", first.error);
    assert_eq!(second.error, None, "{:?}", second.error);

    let calls = server.join().unwrap();
    let first_auth = calls[0].header("authorization");
    assert_eq!(first_auth.len(), 1);
    assert_eq!(
        first_auth,
        calls[1].header("authorization"),
        "the same clock and request sign the same way"
    );
    let auth = first_auth[0];
    assert!(
        auth.starts_with(
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/execute-api/aws4_request, SignedHeaders="
        ),
        "{auth}"
    );
    assert!(auth.contains("x-amz-date"), "{auth}");
    assert!(auth.contains("x-amz-security-token"), "{auth}");
    assert!(auth.contains("Signature="), "{auth}");
    assert_eq!(calls[0].header("x-amz-date"), ["20150830T123600Z"]);
    assert_eq!(
        calls[0].header("x-amz-content-sha256"),
        ["015abd7f5cc57a2dd94b7590f04ad8084273905ee33ec5cebeae62276a97f862"]
    );
    assert_eq!(calls[0].header("x-amz-security-token"), ["session-token"]);
    assert_eq!(calls[0].target(), "/a?b=2&a=1");
    assert_eq!(calls[0].body_text(), "{\"a\":1}");
}

fn challenge_401(header: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 401 Unauthorized\r\n{header}\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnext"
    )
    .into_bytes()
}

fn keep_alive_401(header: &str) -> Vec<u8> {
    format!("HTTP/1.1 401 Unauthorized\r\n{header}\r\nContent-Length: 4\r\n\r\nnext").into_bytes()
}

#[tokio::test]
async fn digest_answers_a_401_challenge_and_retries_once() {
    let (url, server) = serve(vec![
        challenge_401(
            r#"WWW-Authenticate: Digest realm="test", qop="auth", nonce="abc123", algorithm=MD5"#,
        ),
        ok(),
    ]);
    let mut req = post(format!("{url}/protected?x=1"), BodyType::None);
    req.method = HttpMethod::Get;
    req.auth_type = AuthType::Digest;
    req.digest_username = "Mufasa".into();
    req.digest_password = "Circle of Life".into();

    let response = send(&req).await;

    assert_eq!(response.error, None, "{:?}", response.error);
    assert_eq!(response.status, 200);
    let calls = server.join().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(calls[0].header("authorization").is_empty());
    let auth = calls[1].header("authorization");
    assert_eq!(auth.len(), 1);
    let auth = auth[0];
    assert!(
        auth.starts_with(r#"Digest username="Mufasa", realm="test""#),
        "{auth}"
    );
    assert!(auth.contains(r#"uri="/protected?x=1""#), "{auth}");
    assert!(auth.contains(r#"algorithm=MD5"#), "{auth}");
    assert!(auth.contains("qop=auth, nc=00000001"), "{auth}");
    let response_field = auth
        .split("response=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap();
    assert_eq!(response_field.len(), 32, "{auth}");
    assert!(response_field.chars().all(|c| c.is_ascii_hexdigit()));
}

#[tokio::test]
async fn digest_auth_int_resends_the_request_body() {
    let (url, server) = serve(vec![
        challenge_401(
            r#"WWW-Authenticate: Digest realm="r", qop="auth-int", nonce="n", algorithm=SHA-256"#,
        ),
        ok(),
    ]);
    let mut req = post(format!("{url}/items"), BodyType::Json);
    req.body = r#"{"a":1}"#.into();
    req.auth_type = AuthType::Digest;
    req.digest_username = "u".into();
    req.digest_password = "p".into();

    let response = send(&req).await;

    assert_eq!(response.error, None, "{:?}", response.error);
    assert_eq!(response.status, 200);
    let calls = server.join().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].body_text(), r#"{"a":1}"#);
    assert_eq!(calls[1].body_text(), r#"{"a":1}"#);
    let auth = calls[1].header("authorization")[0];
    assert!(auth.contains("qop=auth-int, nc=00000001"), "{auth}");
    assert!(auth.contains("algorithm=SHA-256"), "{auth}");
}

#[tokio::test]
async fn digest_stops_after_one_retry_when_the_credentials_are_rejected() {
    let (url, server) = serve(vec![
        challenge_401(r#"WWW-Authenticate: Digest realm="r", nonce="n1""#),
        challenge_401(r#"WWW-Authenticate: Digest realm="r", nonce="n2""#),
    ]);
    let mut req = post(format!("{url}/protected"), BodyType::None);
    req.method = HttpMethod::Get;
    req.auth_type = AuthType::Digest;
    req.digest_username = "u".into();
    req.digest_password = "wrong".into();

    let response = send(&req).await;

    assert_eq!(response.error, None, "{:?}", response.error);
    assert_eq!(response.status, 401);
    assert_eq!(server.join().unwrap().len(), 2);
}

#[tokio::test]
async fn digest_reports_a_streamed_body_it_cannot_resend() {
    let (url, server) = serve_once(challenge_401(
        r#"WWW-Authenticate: Digest realm="r", qop="auth", nonce="n""#,
    ));
    let mut req = post(format!("{url}/upload"), BodyType::FormData);
    req.auth_type = AuthType::Digest;
    req.digest_username = "u".into();
    req.digest_password = "p".into();
    req.form_data_fields = vec![file("avatar", "avatar.png", b"png", "image/png")];

    let response = send(&req).await;

    let error = response.error.expect("streamed digest body is refused");
    assert!(error.starts_with("Digest authentication:"), "{error}");
    assert!(error.contains("stream"), "{error}");
    let _ = server.join();
}

fn ntlm_type2_challenge() -> Vec<u8> {
    const FLAGS: u32 = 0x0000_0001 | 0x0008_0000 | 0x0080_0000;
    let target_info = b"\x02\x00\x04\x00ABCD\x00\x00\x00\x00";
    let mut message = Vec::new();
    message.extend_from_slice(b"NTLMSSP\0");
    message.extend_from_slice(&2u32.to_le_bytes());
    message.extend_from_slice(&[0u8; 8]);
    message.extend_from_slice(&FLAGS.to_le_bytes());
    message.extend_from_slice(&[0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef]);
    message.extend_from_slice(&[0u8; 8]);
    message.extend_from_slice(&u16::try_from(target_info.len()).unwrap().to_le_bytes());
    message.extend_from_slice(&u16::try_from(target_info.len()).unwrap().to_le_bytes());
    message.extend_from_slice(&48u32.to_le_bytes());
    message.extend_from_slice(target_info);
    message
}

fn ntlm_token(header: &str) -> Vec<u8> {
    let token = header
        .strip_prefix("NTLM ")
        .unwrap_or_else(|| panic!("not an NTLM header: {header}"));
    general_purpose::STANDARD.decode(token).unwrap()
}

fn ntlm_sec_buffer(message: &[u8], field: usize) -> (usize, usize) {
    let at = 12 + field * 8;
    let len = u16::from_le_bytes([message[at], message[at + 1]]) as usize;
    let offset = u32::from_le_bytes(message[at + 4..at + 8].try_into().unwrap()) as usize;
    (len, offset)
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16(&units).unwrap()
}

#[tokio::test]
async fn ntlm_runs_type1_and_type3_over_one_keep_alive_connection() {
    let type2 = ntlm_type2_challenge();
    let accepted = format!(
        "WWW-Authenticate: NTLM {}",
        general_purpose::STANDARD.encode(&type2)
    );
    let (url, server) = serve_on_one_connection(vec![
        keep_alive_401("WWW-Authenticate: NTLM"),
        keep_alive_401(&accepted),
        ok(),
    ]);
    let mut req = post(format!("{url}/secure"), BodyType::None);
    req.method = HttpMethod::Get;
    req.auth_type = AuthType::Ntlm;
    req.ntlm_username = "alice".into();
    req.ntlm_password = "secret".into();
    req.ntlm_domain = "CORP".into();

    let response = send(&req).await;

    assert_eq!(response.error, None, "{:?}", response.error);
    assert_eq!(response.status, 200);
    let calls = server.join().unwrap();
    assert_eq!(calls.len(), 3);
    assert!(calls[0].header("authorization").is_empty());

    let type1 = ntlm_token(calls[1].header("authorization")[0]);
    assert_eq!(&type1[..8], b"NTLMSSP\0");
    assert_eq!(u32::from_le_bytes(type1[8..12].try_into().unwrap()), 1);

    let type3 = ntlm_token(calls[2].header("authorization")[0]);
    assert_eq!(&type3[..8], b"NTLMSSP\0");
    assert_eq!(u32::from_le_bytes(type3[8..12].try_into().unwrap()), 3);
    assert_eq!(
        u32::from_le_bytes(type3[60..64].try_into().unwrap()),
        u32::from_le_bytes(type2[20..24].try_into().unwrap())
    );
    let (domain_len, domain_off) = ntlm_sec_buffer(&type3, 2);
    assert_eq!(
        decode_utf16le(&type3[domain_off..domain_off + domain_len]),
        "CORP"
    );
    let (user_len, user_off) = ntlm_sec_buffer(&type3, 3);
    assert_eq!(
        decode_utf16le(&type3[user_off..user_off + user_len]),
        "alice"
    );
    let (nt_len, nt_off) = ntlm_sec_buffer(&type3, 1);
    assert_eq!(nt_len, 16 + 32 + 12);
    let blob = &type3[nt_off + 16..nt_off + nt_len];
    assert_eq!(&blob[..8], &[0x01, 0x01, 0x00, 0x00, 0, 0, 0, 0]);
    assert_eq!(&blob[28..40], b"\x02\x00\x04\x00ABCD\x00\x00\x00\x00");
    assert_eq!(&blob[40..], &[0u8; 4]);
}

#[tokio::test]
async fn ntlm_returns_the_final_401_without_looping() {
    let type2 = ntlm_type2_challenge();
    let accepted = format!(
        "WWW-Authenticate: NTLM {}",
        general_purpose::STANDARD.encode(&type2)
    );
    let (url, server) = serve_on_one_connection(vec![
        keep_alive_401("WWW-Authenticate: NTLM"),
        keep_alive_401(&accepted),
        keep_alive_401(&accepted),
    ]);
    let mut req = post(format!("{url}/secure"), BodyType::None);
    req.method = HttpMethod::Get;
    req.auth_type = AuthType::Ntlm;
    req.ntlm_username = "alice".into();
    req.ntlm_password = "wrong".into();

    let response = send(&req).await;

    assert_eq!(response.error, None, "{:?}", response.error);
    assert_eq!(response.status, 401);
    assert_eq!(server.join().unwrap().len(), 3);
}

#[tokio::test]
async fn ntlm_reports_a_streamed_body_it_cannot_resend() {
    let (url, server) = serve_once(keep_alive_401("WWW-Authenticate: NTLM"));
    let mut req = post(format!("{url}/upload"), BodyType::FormData);
    req.auth_type = AuthType::Ntlm;
    req.ntlm_username = "u".into();
    req.ntlm_password = "p".into();
    req.form_data_fields = vec![file("avatar", "avatar.png", b"png", "image/png")];

    let response = send(&req).await;

    let error = response.error.expect("streamed NTLM body is refused");
    assert!(error.starts_with("NTLM authentication:"), "{error}");
    assert!(error.contains("stream"), "{error}");
    let _ = server.join();
}
