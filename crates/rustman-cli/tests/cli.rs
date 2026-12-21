//! `rustman-cli` end to end: the built binary against a local server.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use rustman_core::domain::collection::{
    Collection, CollectionProxy, CollectionSettings, ExampleResponse, ProxyMode, ResponseExample,
    SavedRequest, SavedRequestSnapshot,
};
use rustman_core::domain::environment::{AppEnvironment, EnvVariable};
use rustman_core::domain::group::{Group, ImportedCollection};
use rustman_core::domain::request::{HttpMethod, KeyValue};
use rustman_core::store::{Change, SessionStore, WorkspaceStore};
use rustman_formats::import::{ExportOptions, native_export};
use rustman_store::SqliteStore;
use rustman_testkit::TempDir;

/// A local server: `/fail` answers 500 and anything else 200. Each request
/// head is passed on before the reply goes out, so once the CLI has exited,
/// [`heads`] holds everything it sent.
fn serve() -> (String, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (sent, heads) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            answer(stream.unwrap(), &sent);
        }
    });
    (base, heads)
}

fn heads(heads: &Receiver<String>) -> Vec<String> {
    heads.try_iter().collect()
}

fn answer(mut stream: TcpStream, heads: &Sender<String>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let head = read_head(&mut stream);
    let (status, extra, body) = if head.starts_with("GET /fail ") {
        ("500 Internal Server Error", "", "ok")
    } else if head.starts_with("POST /token ") {
        (
            "200 OK",
            "",
            r#"{"access_token":"cli-token","expires_in":3600}"#,
        )
    } else if head.starts_with("GET /digest ")
        && !head.to_ascii_lowercase().contains("\r\nauthorization:")
    {
        (
            "401 Unauthorized",
            "WWW-Authenticate: Digest realm=\"r\", qop=\"auth\", nonce=\"n\", algorithm=MD5\r\n",
            "ok",
        )
    } else {
        ("200 OK", "", "ok")
    };
    heads.send(head).unwrap();
    let reply = format!(
        "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(reply.as_bytes()).unwrap();
}

/// Reads one request head from `stream`.
fn read_head(stream: &mut TcpStream) -> String {
    let mut raw = Vec::new();
    let mut buf = [0; 4096];
    loop {
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0, "the client closed before sending a request head");
        raw.extend_from_slice(&buf[..n]);
        if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            return String::from_utf8_lossy(&raw[..end]).into_owned();
        }
    }
}

/// A keep-alive server for NTLM: the negotiate probe and the Type 2 challenge
/// are answered on one connection, then the Type 3 request gets 200.
fn serve_ntlm() -> (String, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (sent, heads) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let replies = [
            "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: NTLM\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: NTLM TlRMTVNTUAACAAAAAAAAAAAAAAABAIgAASNFZ4mrze8AAAAAAAAAAAwADAAwAAAAAgAEAEFCQ0QAAAAA\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
        ];
        for reply in replies {
            let head = read_head(&mut stream);
            sent.send(head).unwrap();
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    (base, heads)
}

fn request(collection: &Collection, name: &str, path: &str, order: i64) -> SavedRequest {
    let mut request = SavedRequest::new_in(collection.id.clone(), name.into());
    request.method = HttpMethod::Get;
    request.url = format!("{{{{base}}}}{path}");
    request.sort_order = order;
    request.headers = vec![KeyValue {
        id: "h".into(),
        key: "X-Token".into(),
        value: "{{token}}".into(),
        enabled: true,
    }];
    request
}

fn collection() -> (Collection, Vec<SavedRequest>) {
    let collection = Collection {
        description: String::new(),
        id: "col-cli".into(),
        name: "Shop".into(),
        created_at: 0,
        source: None,
        variables: Vec::new(),
        settings: None,
        tags: Vec::new(),
    };
    let requests = vec![
        request(&collection, "Healthy", "/ok", 0),
        request(&collection, "Broken", "/fail", 1),
    ];
    (collection, requests)
}

fn collection_file(dir: &TempDir) -> String {
    let (collection, requests) = collection();
    let path = dir.path().join("shop.json");
    let file = ImportedCollection {
        collection,
        requests,
        groups: Vec::new(),
    };
    std::fs::write(&path, native_export(&file, ExportOptions::default())).unwrap();
    path.to_string_lossy().into_owned()
}

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rustman-cli"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_collection_file_runs_in_order_and_a_failure_sets_the_exit_status() {
    let dir = TempDir::new("cli-file");
    let file = collection_file(&dir);
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &file,
        "--var",
        &format!("base={base}"),
        "--var",
        "token=t1",
    ]);

    let heads = heads(&server);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let printed = stdout(&output);
    let lines: Vec<&str> = printed.lines().collect();
    assert!(
        lines[0].starts_with("200 ") && lines[0].ends_with("GET Healthy"),
        "{printed}"
    );
    assert!(
        lines[1].starts_with("500 ") && lines[1].ends_with("GET Broken"),
        "{printed}"
    );
    assert!(printed.ends_with("2 requests, 1 failed\n"), "{printed}");
    assert!(heads[0].starts_with("GET /ok ") && heads[1].starts_with("GET /fail "));
    assert!(
        heads
            .iter()
            .all(|h| h.to_ascii_lowercase().contains("x-token: t1"))
    );
}

#[test]
fn json_output_reports_every_request() {
    let dir = TempDir::new("cli-json");
    let file = collection_file(&dir);
    let (base, server) = serve();

    let output = cli(&["run", &file, "--json", "--var", &format!("base={base}")]);

    heads(&server);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        (report["total"].as_u64(), report["failed"].as_u64()),
        (Some(2), Some(1))
    );
    let requests = report["requests"].as_array().unwrap();
    assert_eq!(requests[0]["status"], 200);
    assert_eq!(requests[0]["url"], format!("{base}/ok"));
    assert_eq!(requests[0]["size"], 2);
    assert_eq!(requests[1]["passed"], false);
}

#[test]
fn one_request_can_be_picked_by_name() {
    let dir = TempDir::new("cli-pick");
    let file = collection_file(&dir);
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &file,
        "--request",
        "Healthy",
        "--var",
        &format!("base={base}"),
    ]);

    assert_eq!(heads(&server).len(), 1);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(stdout(&output).ends_with("1 request, 0 failed\n"));
}

fn saved_workspace(data_dir: &Path, base: &str) {
    let (collection, requests) = collection();
    let env = AppEnvironment {
        id: "env-staging".into(),
        name: "Staging".into(),
        variables: vec![
            EnvVariable::new("base".to_owned(), base.to_owned()),
            EnvVariable::new("token".to_owned(), "from-env".to_owned()),
        ],
        is_active: false,
        color: None,
        parent_id: None,
    };
    let mut changes = vec![
        Change::PutCollection(collection),
        Change::PutEnvironment(env),
    ];
    changes.extend(
        requests
            .into_iter()
            .map(|r| Change::PutRequest(Box::new(r))),
    );
    SqliteStore::open(data_dir)
        .unwrap()
        .apply(&changes)
        .unwrap();
}

#[test]
fn a_saved_collection_runs_with_a_saved_environment() {
    let dir = TempDir::new("cli-store");
    let (base, server) = serve();
    saved_workspace(dir.path(), &base);
    let data_dir = dir.path().to_string_lossy().into_owned();

    let output = cli(&[
        "run",
        "Shop",
        "--data-dir",
        &data_dir,
        "--env",
        "Staging",
        "--request",
        "Healthy",
    ]);

    let heads = heads(&server);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(
        heads[0].to_ascii_lowercase().contains("x-token: from-env"),
        "{heads:?}"
    );
}

fn header(key: &str, value: &str) -> KeyValue {
    KeyValue {
        id: key.into(),
        key: key.into(),
        value: value.into(),
        enabled: true,
    }
}

/// A saved workspace where every scope defines `level`/`over`/`from_*`
/// (collection, folder, parent and child environments, request, global),
/// and one request `Healthy` that sends them all.
fn scoped_workspace(dir: &TempDir, host: &str) {
    use rustman_core::domain::group::Group;
    let (mut collection, requests) = collection();
    collection.variables = vec![
        EnvVariable::new("host".into(), host.to_owned()),
        EnvVariable::new("level".into(), "collection".into()),
        EnvVariable::new("from_collection".into(), "col".into()),
    ];
    let mut scoped = requests[0].clone();
    scoped.url =
        "http://{{host}}/{{from_collection}}/{{from_folder}}/{{from_parent}}/{{from_request}}"
            .into();
    scoped.params.clear();
    scoped.headers = vec![
        header("X-Level", "{{level}}"),
        header("X-Global", "{{from_global}}"),
        header("X-Over", "{{over}}"),
    ];
    scoped.group_id = Some("grp-folder".into());
    scoped.request_vars = vec![EnvVariable::new("from_request".into(), "req".into())];
    let folder = Group {
        description: String::new(),
        id: "grp-folder".into(),
        parent_id: "col-cli".into(),
        parent_is_collection: true,
        name: "Folder".into(),
        sort_order: 0,
        variables: vec![
            EnvVariable::new("from_folder".into(), "folder".into()),
            EnvVariable::new("over".into(), "folder".into()),
        ],
        auth: None,
        tags: Vec::new(),
        scripts: Default::default(),
    };
    let env = |id: &str, name: &str, vars: Vec<EnvVariable>, parent: Option<&str>| AppEnvironment {
        id: id.into(),
        name: name.into(),
        variables: vars,
        is_active: false,
        color: None,
        parent_id: parent.map(str::to_owned),
    };
    let changes = vec![
        Change::PutCollection(collection),
        Change::AddGroup(Box::new(folder)),
        Change::PutRequest(Box::new(scoped)),
        Change::PutEnvironment(env(
            "env-parent",
            "Parent",
            vec![
                EnvVariable::new("from_parent".into(), "parent".into()),
                EnvVariable::new("over".into(), "parent".into()),
            ],
            None,
        )),
        Change::PutEnvironment(env(
            "env-child",
            "Child",
            vec![EnvVariable::new("level".into(), "env".into())],
            Some("env-parent"),
        )),
        Change::SetGlobalVariables(std::collections::BTreeMap::from([(
            "from_global".to_owned(),
            "glob".to_owned(),
        )])),
    ];
    SqliteStore::open(dir.path())
        .unwrap()
        .apply(&changes)
        .unwrap();
}

#[test]
fn every_saved_scope_resolves_and_the_nearest_layer_wins() {
    let dir = TempDir::new("cli-scopes");
    let (base, server) = serve();
    scoped_workspace(&dir, base.trim_start_matches("http://"));
    let data_dir = dir.path().to_string_lossy().into_owned();
    let output = cli(&[
        "run",
        "Shop",
        "--data-dir",
        &data_dir,
        "--env",
        "Child",
        "--request",
        "Healthy",
        "--var",
        "over=cli",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server).remove(0);
    let lower = wire.to_ascii_lowercase();
    assert!(
        wire.starts_with("GET /col/folder/parent/req HTTP/1.1"),
        "collection > folder > parent env > request scopes: {wire}"
    );
    assert!(
        lower.contains("x-level: env\r\n"),
        "environment beats collection/folder: {wire}"
    );
    assert!(lower.contains("x-global: glob\r\n"), "{wire}");
    assert!(
        lower.contains("x-over: cli\r\n"),
        "--var is the runtime override: {wire}"
    );
}

#[test]
fn event_stream_requests_are_skipped_and_never_sent() {
    let dir = TempDir::new("cli-sse");
    let (collection, _) = collection();
    let mut events = request(&collection, "Events", "/events", 0);
    events.headers.push(header("Accept", "text/event-stream"));
    let healthy = request(&collection, "Healthy", "/ok", 1);
    let path = dir.path().join("sse.json");
    let file = ImportedCollection {
        collection,
        requests: vec![events, healthy],
        groups: Vec::new(),
    };
    std::fs::write(&path, native_export(&file, ExportOptions::default())).unwrap();
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &path.to_string_lossy(),
        "--var",
        &format!("base={base}"),
    ]);

    let heads = heads(&server);
    assert_eq!(heads.len(), 1, "the SSE request never reached the server");
    assert!(heads[0].starts_with("GET /ok "), "{heads:?}");
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let printed = stdout(&output);
    assert!(
        printed.lines().any(|l| l.starts_with("SKIP")
            && l.contains("GET Events")
            && l.contains("skipped (SSE)")),
        "{printed}"
    );
    assert!(printed.contains("GET Healthy"), "{printed}");
    assert!(
        printed.ends_with("2 requests, 1 skipped, 0 failed\n"),
        "{printed}"
    );
}

#[test]
fn a_collection_event_stream_accept_header_skips_unless_the_request_overrides_it() {
    let dir = TempDir::new("cli-sse-collection");
    let (mut collection, _) = collection();
    collection.settings = Some(Box::new(CollectionSettings {
        headers: vec![header("Accept", "text/event-stream")],
        ..CollectionSettings::default()
    }));
    let inherited = request(&collection, "Events", "/events", 0);
    let mut json = request(&collection, "Json", "/ok", 1);
    json.headers.push(header("accept", "application/json"));
    let path = dir.path().join("sse-collection.json");
    let file = ImportedCollection {
        collection,
        requests: vec![inherited, json],
        groups: Vec::new(),
    };
    std::fs::write(&path, native_export(&file, ExportOptions::default())).unwrap();
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &path.to_string_lossy(),
        "--json",
        "--var",
        &format!("base={base}"),
    ]);

    let heads = heads(&server);
    assert_eq!(heads.len(), 1);
    assert!(
        heads[0]
            .to_ascii_lowercase()
            .contains("accept: application/json"),
        "{heads:?}"
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        (
            report["total"].as_u64(),
            report["skipped"].as_u64(),
            report["failed"].as_u64()
        ),
        (Some(2), Some(1), Some(0))
    );
    assert_eq!(report["requests"][0]["skipped"], true);
    assert_eq!(report["requests"][1]["skipped"], serde_json::Value::Null);
    assert_eq!(report["requests"][1]["status"], 200);
}

#[test]
fn nothing_to_run_is_a_usage_error() {
    let dir = TempDir::new("cli-errors");
    let data_dir = dir.path().to_string_lossy().into_owned();

    let output = cli(&["run", "Shop", "--data-dir", &data_dir]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("no saved Rustman data in"),
        "{}",
        stderr(&output)
    );
    assert!(
        !dir.path().join("rustman.db").exists(),
        "no database is created"
    );

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let output = Command::new(env!("CARGO_BIN_EXE_rustman-cli"))
            .args(["run".as_ref(), std::ffi::OsStr::from_bytes(b"caf\xe9.json")])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
        assert!(
            stderr(&output).contains("argument 'caf\u{fffd}.json' is not valid UTF-8"),
            "{}",
            stderr(&output)
        );
    }

    let output = cli(&["fly"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("unknown command 'fly'"));
    assert!(stderr(&output).contains("Usage: rustman-cli run"));

    let file = collection_file(&dir);
    let output = cli(&["run", &file, "--request", "Nope"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("no request is called 'Nope'"));
}

#[test]
fn a_postman_collection_s_variables_are_used_under_the_given_ones() {
    let dir = TempDir::new("cli-postman-vars");
    let file = dir.path().join("postman.json");
    let (base, server) = serve();
    let collection = serde_json::json!({
        "info": {
            "name": "PM",
            "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
        },
        "item": [{
            "name": "Ping",
            "request": {
                "method": "GET",
                "url": "{{base}}/ok",
                "header": [{ "key": "X-Token", "value": "{{token}}" }]
            }
        }],
        "variable": [
            { "key": "base", "value": base },
            { "key": "token", "value": "from-collection" }
        ]
    });
    std::fs::write(&file, collection.to_string()).unwrap();
    let file = file.to_string_lossy().into_owned();

    let output = cli(&["run", &file]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let output = cli(&["run", &file, "--var", "token=typed"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));

    let heads: Vec<String> = heads(&server)
        .iter()
        .map(|h| h.to_ascii_lowercase())
        .collect();
    assert!(heads[0].contains("x-token: from-collection"), "{heads:?}");
    assert!(heads[1].contains("x-token: typed"), "{heads:?}");
}

#[test]
fn a_postman_collection_runs_too() {
    let dir = TempDir::new("cli-postman");
    let file = dir.path().join("postman.json");
    std::fs::write(
        &file,
        r#"{
            "info": {
                "name": "PM",
                "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
            },
            "item": [{ "name": "Ping", "request": { "method": "GET", "url": "{{base}}/ok" } }]
        }"#,
    )
    .unwrap();
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &file.to_string_lossy(),
        "--var",
        &format!("base={base}"),
    ]);

    assert!(heads(&server)[0].starts_with("GET /ok "));
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(stdout(&output).contains("GET Ping"));
}

/// A file with `Login`, whose test script stores a token, then `Profile`,
/// which sends it, and whose own test fails.
fn scripted_file(dir: &TempDir) -> String {
    let (collection, _) = collection();
    let mut login = request(&collection, "Login", "/login", 0);
    login.headers.clear();
    login.test_script =
        "set_env(\"token\", \"from-login\")\ntest(\"logged in\", response.status == 200)".into();
    let mut profile = request(&collection, "Profile", "/profile", 1);
    profile.test_script = "test(\"is created\", response.status == 201)".into();
    let path = dir.path().join("scripted.json");
    let file = ImportedCollection {
        collection,
        requests: vec![login, profile],
        groups: Vec::new(),
    };
    std::fs::write(&path, native_export(&file, ExportOptions::default())).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn a_script_sets_a_variable_the_next_request_sends_and_a_failed_test_fails_the_run() {
    let dir = TempDir::new("cli-scripts");
    let file = scripted_file(&dir);
    let (base, server) = serve();

    let output = cli(&["run", &file, "--var", &format!("base={base}")]);

    let heads = heads(&server);
    assert!(
        heads[1]
            .to_ascii_lowercase()
            .contains("x-token: from-login"),
        "{heads:?}"
    );
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let printed = stdout(&output);
    assert!(printed.contains("failed: is created"), "{printed}");
    assert!(!printed.contains("failed: logged in"), "{printed}");
    assert!(printed.ends_with("2 requests, 1 failed\n"), "{printed}");
}

#[test]
fn the_report_shows_the_url_as_sent_with_its_credentials_masked() {
    let dir = TempDir::new("cli-report-url");
    let (collection, _) = collection();
    let mut keyed = request(&collection, "Keyed", "/ok", 0);
    let param = |key: &str, value: &str| KeyValue {
        id: key.into(),
        key: key.into(),
        value: value.into(),
        enabled: true,
    };
    keyed.params = vec![param("api_key", "{{key}}"), param("step", "{{step}}")];
    keyed.test_script = "set_env(\"step\", \"after\")".into();
    let path = dir.path().join("keyed.json");
    let file = ImportedCollection {
        collection,
        requests: vec![keyed],
        groups: Vec::new(),
    };
    std::fs::write(&path, native_export(&file, ExportOptions::default())).unwrap();
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &path.to_string_lossy(),
        "--json",
        "--var",
        &format!("base={base}"),
        "--var",
        "key=s3cret",
        "--var",
        "step=before",
    ]);

    let heads = heads(&server);
    assert!(
        heads[0].starts_with("GET /ok?api_key=s3cret&step=before "),
        "{heads:?}"
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["requests"][0]["url"],
        format!("{base}/ok?api_key=***&step=before")
    );
}

#[test]
fn json_output_lists_each_test() {
    let dir = TempDir::new("cli-scripts-json");
    let file = scripted_file(&dir);
    let (base, server) = serve();

    let output = cli(&["run", &file, "--json", "--var", &format!("base={base}")]);

    heads(&server);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["requests"][1]["tests"],
        serde_json::json!([{ "name": "is created", "passed": false }])
    );
    assert_eq!(report["requests"][0]["passed"], true);
}

#[test]
fn no_scripts_runs_none() {
    let dir = TempDir::new("cli-no-scripts");
    let file = scripted_file(&dir);
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &file,
        "--no-scripts",
        "--var",
        &format!("base={base}"),
        "--var",
        "token=typed",
    ]);

    let heads = heads(&server);
    assert!(
        heads[1].to_ascii_lowercase().contains("x-token: typed"),
        "{heads:?}"
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}

#[test]
fn a_saved_collection_runs_the_app_s_global_scripts() {
    let dir = TempDir::new("cli-global");
    let (base, server) = serve();
    saved_workspace(dir.path(), &base);
    let mut store = SqliteStore::open(dir.path()).unwrap();
    store
        .save_session(&serde_json::json!({ "global_test_script": "test(\"global\", true)" }))
        .unwrap();
    drop(store);
    let data_dir = dir.path().to_string_lossy().into_owned();

    let output = cli(&[
        "run",
        "Shop",
        "--data-dir",
        &data_dir,
        "--request",
        "Healthy",
        "--json",
    ]);

    heads(&server);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["requests"][0]["tests"],
        serde_json::json!([{ "name": "global", "passed": true }])
    );
}

#[test]
fn a_saved_collection_uses_the_app_s_saved_proxy() {
    let dir = TempDir::new("cli-proxy");
    saved_workspace(dir.path(), "http://upstream.invalid");
    let (proxy, proxied) = serve();
    let (host, port) = proxy
        .strip_prefix("http://")
        .unwrap()
        .rsplit_once(':')
        .unwrap();
    let mut store = SqliteStore::open(dir.path()).unwrap();
    store
        .save_session(&serde_json::json!({
            "proxy_settings": {
                "mode": "custom",
                "protocol": "http",
                "hostname": host,
                "port": port,
                "username": "ada",
                "password": "secret",
                "auth_enabled": true,
                "bypass_proxy": ""
            }
        }))
        .unwrap();
    drop(store);
    let data_dir = dir.path().to_string_lossy().into_owned();

    let output = cli(&[
        "run",
        "Shop",
        "--data-dir",
        &data_dir,
        "--env",
        "Staging",
        "--request",
        "Healthy",
    ]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&proxied);
    assert_eq!(wire.len(), 1, "{wire:?}");
    assert!(
        wire[0].starts_with("GET http://upstream.invalid/ok "),
        "{wire:?}"
    );
    let auth = wire[0].lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("proxy-authorization")
            .then(|| value.trim())
    });
    assert_eq!(auth, Some("Basic YWRhOnNlY3JldA=="), "{wire:?}");
}

#[test]
fn a_collection_proxy_overrides_the_saved_global_proxy() {
    let dir = TempDir::new("cli-collection-proxy");
    saved_workspace(dir.path(), "http://upstream.invalid");
    let (proxy, proxied) = serve();
    let (host, port) = proxy
        .strip_prefix("http://")
        .unwrap()
        .rsplit_once(':')
        .unwrap();
    let mut store = SqliteStore::open(dir.path()).unwrap();
    store
        .save_session(&serde_json::json!({ "proxy_settings": { "mode": "off" } }))
        .unwrap();
    let (mut collection, _) = collection();
    collection.settings = Some(Box::new(CollectionSettings {
        proxy: CollectionProxy {
            mode: ProxyMode::Custom,
            hostname: host.into(),
            port: port.into(),
            ..CollectionProxy::default()
        },
        ..CollectionSettings::default()
    }));
    store.apply(&[Change::PutCollection(collection)]).unwrap();
    drop(store);
    let data_dir = dir.path().to_string_lossy().into_owned();

    let output = cli(&[
        "run",
        "Shop",
        "--data-dir",
        &data_dir,
        "--env",
        "Staging",
        "--request",
        "Healthy",
    ]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&proxied);
    assert_eq!(wire.len(), 1, "{wire:?}");
    assert!(
        wire[0].starts_with("GET http://upstream.invalid/ok "),
        "{wire:?}"
    );
}

#[test]
fn a_collection_can_turn_off_the_saved_global_proxy() {
    let dir = TempDir::new("cli-proxy-off");
    saved_workspace(dir.path(), "http://upstream.invalid");
    let (proxy, proxied) = serve();
    let (host, port) = proxy
        .strip_prefix("http://")
        .unwrap()
        .rsplit_once(':')
        .unwrap();
    let mut store = SqliteStore::open(dir.path()).unwrap();
    store
        .save_session(&serde_json::json!({
            "proxy_settings": {
                "mode": "custom",
                "protocol": "http",
                "hostname": host,
                "port": port,
                "auth_enabled": false,
                "bypass_proxy": ""
            }
        }))
        .unwrap();
    let (mut collection, _) = collection();
    collection.settings = Some(Box::new(CollectionSettings {
        proxy: CollectionProxy {
            mode: ProxyMode::Off,
            ..CollectionProxy::default()
        },
        ..CollectionSettings::default()
    }));
    store.apply(&[Change::PutCollection(collection)]).unwrap();
    drop(store);
    let data_dir = dir.path().to_string_lossy().into_owned();

    let output = cli(&[
        "run",
        "Shop",
        "--data-dir",
        &data_dir,
        "--env",
        "Staging",
        "--request",
        "Healthy",
    ]);

    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        heads(&proxied).is_empty(),
        "turning the collection proxy off must not fall back to the global proxy"
    );
}

#[test]
fn inherited_auth_resolves_folder_first_then_collection() {
    use rustman_core::domain::collection::{CollectionAuth, CollectionSettings};
    use rustman_core::domain::group::Group;
    use rustman_core::domain::request::AuthType;

    let dir = TempDir::new("cli-inherit-auth");
    let (base, server) = serve();
    let (mut collection, requests) = collection();
    let settings = CollectionSettings {
        auth: CollectionAuth {
            auth_type: AuthType::Bearer,
            bearer_token: "collection-token".into(),
            ..CollectionAuth::default()
        },
        ..CollectionSettings::default()
    };
    collection.settings = Some(Box::new(settings));

    let mut in_folder = requests[0].clone();
    in_folder.id = "req-in-folder".into();
    in_folder.name = "InFolder".into();
    in_folder.url = base.clone() + "/in-folder";
    in_folder.auth_type = AuthType::Inherit;
    in_folder.group_id = Some("grp-auth".into());
    let mut at_root = requests[0].clone();
    at_root.id = "req-at-root".into();
    at_root.name = "AtRoot".into();
    at_root.url = base.clone() + "/at-root";
    at_root.auth_type = AuthType::Inherit;

    let mut folder = Group::new("col-cli".into(), true, "Authed".into(), 0);
    folder.id = "grp-auth".into();
    folder.auth = Some(CollectionAuth {
        auth_type: AuthType::Basic,
        basic_user: "folder-user".into(),
        basic_pass: "folder-pass".into(),
        ..CollectionAuth::default()
    });

    SqliteStore::open(dir.path())
        .unwrap()
        .apply(&[
            Change::PutCollection(collection),
            Change::AddGroup(Box::new(folder)),
            Change::PutRequest(Box::new(in_folder)),
            Change::PutRequest(Box::new(at_root)),
        ])
        .unwrap();

    let data_dir = dir.path().to_string_lossy().into_owned();
    let output = cli(&["run", "Shop", "--data-dir", &data_dir]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 2, "both requests sent: {wire:?}");
    let expected_basic = "Zm9sZGVyLXVzZXI6Zm9sZGVyLXBhc3M="; // base64("folder-user:folder-pass")
    assert!(
        wire.iter()
            .any(|w| w.contains(&format!("authorization: Basic {expected_basic}"))),
        "folder auth wins: {wire:?}"
    );
    assert!(
        wire.iter()
            .any(|w| w.contains("authorization: Bearer collection-token")),
        "collection auth applies at the root: {wire:?}"
    );
}

#[test]
fn digest_auth_retries_from_the_cli() {
    use rustman_core::domain::request::AuthType;

    let dir = TempDir::new("cli-digest");
    let (base, server) = serve();
    let (collection, mut requests) = collection();
    let mut req = requests.remove(0);
    req.id = "req-digest".into();
    req.name = "Digest".into();
    req.url = "{{base}}/digest".into();
    req.headers.clear();
    req.auth_type = AuthType::Digest;
    req.digest_username = "cli-user".into();
    req.digest_password = "cli-pass".into();
    let path = dir.path().join("digest.json");
    std::fs::write(
        &path,
        native_export(
            &ImportedCollection {
                collection,
                requests: vec![req],
                groups: Vec::new(),
            },
            ExportOptions {
                include_secrets: true,
            },
        ),
    )
    .unwrap();

    let output = cli(&[
        "run",
        &path.to_string_lossy(),
        "--var",
        &format!("base={base}"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 2, "challenge then retry: {wire:?}");
    assert!(
        !wire[0].to_ascii_lowercase().contains("\r\nauthorization:"),
        "the first request probes without credentials: {}",
        wire[0]
    );
    assert!(
        wire[1].contains(r#"authorization: Digest username="cli-user""#),
        "the retry answers the challenge: {}",
        wire[1]
    );
}

#[test]
fn ntlm_auth_completes_the_handshake_from_the_cli() {
    use rustman_core::domain::request::AuthType;

    let dir = TempDir::new("cli-ntlm");
    let (base, server) = serve_ntlm();
    let (collection, mut requests) = collection();
    let mut req = requests.remove(0);
    req.id = "req-ntlm".into();
    req.name = "NTLM".into();
    req.url = "{{base}}/ntlm".into();
    req.headers.clear();
    req.auth_type = AuthType::Ntlm;
    req.ntlm_username = "alice".into();
    req.ntlm_password = "secret".into();
    req.ntlm_domain = "CORP".into();
    let path = dir.path().join("ntlm.json");
    std::fs::write(
        &path,
        native_export(
            &ImportedCollection {
                collection,
                requests: vec![req],
                groups: Vec::new(),
            },
            ExportOptions {
                include_secrets: true,
            },
        ),
    )
    .unwrap();

    let output = cli(&[
        "run",
        &path.to_string_lossy(),
        "--var",
        &format!("base={base}"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 3, "probe, Type 1 and Type 3: {wire:?}");
    assert!(
        !wire[0].to_ascii_lowercase().contains("\r\nauthorization:"),
        "the first request probes without credentials: {}",
        wire[0]
    );
    assert!(
        wire[1].contains("authorization: NTLM "),
        "the second sends Type 1: {}",
        wire[1]
    );
    assert!(
        wire[2].contains("authorization: NTLM "),
        "the third sends Type 3: {}",
        wire[2]
    );
}

#[test]
fn oauth2_auto_fetch_gets_a_token_before_the_request() {
    use rustman_core::domain::request::{AuthType, OAuth2Grant};

    let dir = TempDir::new("cli-oauth2");
    let (base, server) = serve();
    let (collection, mut requests) = collection();
    let mut req = requests.remove(0);
    req.id = "req-oauth".into();
    req.name = "OAuth".into();
    req.url = "{{base}}/resource".into();
    req.headers.clear();
    req.auth_type = AuthType::OAuth2;
    req.oauth2_grant = OAuth2Grant::ClientCredentials;
    req.oauth2_access_token_url = "{{base}}/token".into();
    req.oauth2_client_id = "cli-id".into();
    req.oauth2_client_secret = "cli-secret".into();
    req.oauth2_auto_fetch = true;
    let file = ImportedCollection {
        collection,
        requests: vec![req],
        groups: Vec::new(),
    };
    let path = dir.path().join("oauth.json");
    std::fs::write(
        &path,
        native_export(
            &file,
            ExportOptions {
                include_secrets: true,
            },
        ),
    )
    .unwrap();

    let output = cli(&[
        "run",
        &path.to_string_lossy(),
        "--var",
        &format!("base={base}"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 2, "token POST then the request: {wire:?}");
    assert!(
        wire[0].starts_with("POST /token "),
        "the token POST comes first: {}",
        wire[0]
    );
    assert!(
        wire[1].starts_with("GET /resource "),
        "the request follows: {}",
        wire[1]
    );
    assert!(
        wire[1].contains("authorization: Bearer cli-token"),
        "the fetched token is sent: {}",
        wire[1]
    );
}

#[test]
fn oauth2_token_variable_uses_a_token_fetched_earlier_in_the_run() {
    use rustman_core::domain::request::{AuthType, OAuth2Grant};

    let dir = TempDir::new("cli-oauth2-variable");
    let (base, server) = serve();
    let (collection, mut requests) = collection();
    let mut oauth = requests.remove(0);
    oauth.id = "req-oauth".into();
    oauth.name = "OAuth".into();
    oauth.url = "{{base}}/resource".into();
    oauth.sort_order = 0;
    oauth.headers.clear();
    oauth.auth_type = AuthType::OAuth2;
    oauth.oauth2_grant = OAuth2Grant::ClientCredentials;
    oauth.oauth2_access_token_url = "{{base}}/token".into();
    oauth.oauth2_client_id = "cli-id".into();
    oauth.oauth2_client_secret = "cli-secret".into();
    oauth.oauth2_token_id = "shared".into();
    oauth.oauth2_auto_fetch = true;

    let mut use_token = SavedRequest::new_in(collection.id.clone(), "Use token".into());
    use_token.id = "req-use".into();
    use_token.method = HttpMethod::Get;
    use_token.url = "{{base}}/use".into();
    use_token.sort_order = 1;
    use_token.headers = vec![KeyValue {
        id: "h-auth".into(),
        key: "Authorization".into(),
        value: "Bearer {{$oauth2.shared.access_token}}".into(),
        enabled: true,
    }];

    let path = dir.path().join("oauth-variable.json");
    std::fs::write(
        &path,
        native_export(
            &ImportedCollection {
                collection,
                requests: vec![oauth, use_token],
                groups: Vec::new(),
            },
            ExportOptions {
                include_secrets: true,
            },
        ),
    )
    .unwrap();

    let output = cli(&[
        "run",
        &path.to_string_lossy(),
        "--var",
        &format!("base={base}"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 3, "token POST then both requests: {wire:?}");
    assert!(
        wire[0].starts_with("POST /token "),
        "the token POST comes first: {}",
        wire[0]
    );
    assert!(
        wire[2].contains("authorization: Bearer cli-token"),
        "the second request resolves the fetched token: {}",
        wire[2]
    );
}

#[test]
fn aws_sigv4_signs_requests_from_the_cli() {
    use rustman_core::domain::request::AuthType;

    let dir = TempDir::new("cli-awsv4");
    let (base, server) = serve();
    let (collection, mut requests) = collection();
    let mut req = requests.remove(0);
    req.id = "req-aws".into();
    req.name = "Signed".into();
    req.url = "{{base}}/signed".into();
    req.headers.clear();
    req.auth_type = AuthType::AwsV4;
    req.aws_access_key_id = "AKIAEXAMPLE".into();
    req.aws_secret_access_key = "aws-secret".into();
    req.aws_region = "us-east-1".into();
    req.aws_service = "execute-api".into();
    let file = ImportedCollection {
        collection,
        requests: vec![req],
        groups: Vec::new(),
    };
    let path = dir.path().join("aws.json");
    std::fs::write(
        &path,
        native_export(
            &file,
            ExportOptions {
                include_secrets: true,
            },
        ),
    )
    .unwrap();

    let output = cli(&[
        "run",
        &path.to_string_lossy(),
        "--var",
        &format!("base={base}"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 1);
    let lower = wire[0].to_ascii_lowercase();
    assert!(
        lower.contains("authorization: aws4-hmac-sha256 credential=akiaexample/",),
        "{}",
        wire[0]
    );
    assert!(lower.contains("x-amz-date: "), "{}", wire[0]);
    assert!(lower.contains("x-amz-content-sha256: "), "{}", wire[0]);
}

fn write_collection(dir: &TempDir, name: &str, file: &ImportedCollection) -> String {
    let path = dir.path().join(name);
    std::fs::write(&path, native_export(file, ExportOptions::default())).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn csv_rows_drive_iterations_and_the_reports_carry_them() {
    let dir = TempDir::new("cli-csv");
    let (collection, _) = collection();
    let mut item = request(&collection, "Item", "/items/{{id}}", 0);
    item.headers = vec![header("X-Item", "{{name}}")];
    let file = write_collection(
        &dir,
        "items.json",
        &ImportedCollection {
            collection,
            requests: vec![item],
            groups: Vec::new(),
        },
    );
    let csv = dir.path().join("rows.csv");
    std::fs::write(&csv, "id,name\n1,alpha\n2,\"beta,gamma\"\n").unwrap();
    let (base, server) = serve();
    let json_path = dir.path().join("report.json");
    let output = cli(&[
        "run",
        &file,
        "--csv-file-path",
        &csv.to_string_lossy(),
        "--var",
        &format!("base={base}"),
        "--json",
        "--reporter-json",
        &json_path.to_string_lossy(),
    ]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 2, "{wire:?}");
    assert!(wire[0].starts_with("GET /items/1 "), "{}", wire[0]);
    assert!(wire[1].starts_with("GET /items/2 "), "{}", wire[1]);
    assert!(
        wire[0].to_ascii_lowercase().contains("x-item: alpha"),
        "{}",
        wire[0]
    );
    assert!(
        wire[1].to_ascii_lowercase().contains("x-item: beta,gamma"),
        "{}",
        wire[1]
    );

    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["total"], 2);
    assert_eq!(report["iterations"].as_array().unwrap().len(), 2);
    assert_eq!(report["requests"][0]["iteration"], 1);
    assert_eq!(report["requests"][0]["iteration_data"]["id"], "1");
    assert_eq!(report["requests"][1]["iteration"], 2);
    assert_eq!(
        report["requests"][1]["iteration_data"]["name"],
        "beta,gamma"
    );
    let file_report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(file_report["iterations"][1]["iteration"], 2);
    assert_eq!(file_report["requests"][1]["iteration_data"]["id"], "2");
}

#[test]
fn iteration_count_repeats_and_cycles_data_rows() {
    let dir = TempDir::new("cli-iterations");
    let (collection, _) = collection();
    let item = request(&collection, "Item", "/items/{{id}}", 0);
    let file = write_collection(
        &dir,
        "items.json",
        &ImportedCollection {
            collection,
            requests: vec![item],
            groups: Vec::new(),
        },
    );
    let csv = dir.path().join("rows.csv");
    std::fs::write(&csv, "id\n1\n2\n").unwrap();
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &file,
        "--csv-file-path",
        &csv.to_string_lossy(),
        "--iteration-count",
        "3",
        "--json",
        "--var",
        &format!("base={base}"),
    ]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 3, "{wire:?}");
    for (head, id) in wire.iter().zip(["1", "2", "1"]) {
        assert!(head.starts_with(&format!("GET /items/{id} ")), "{head}");
    }
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let iterations: Vec<u64> = report["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["iteration"].as_u64().unwrap())
        .collect();
    assert_eq!(iterations, [1, 2, 3]);

    // Without a data file, --iteration-count repeats the requests.
    let output = cli(&[
        "run",
        &file,
        "--request",
        "Item",
        "--iteration-count",
        "2",
        "--var",
        &format!("base={base}"),
        "--var",
        "id=seven",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 2, "{wire:?}");
    assert!(
        wire.iter().all(|h| h.starts_with("GET /items/seven ")),
        "{wire:?}"
    );
}

#[test]
fn json_data_rows_and_cli_vars_override_them() {
    let dir = TempDir::new("cli-json-data");
    let (collection, _) = collection();
    let item = request(&collection, "Item", "/items/{{id}}?q={{q}}", 0);
    let file = write_collection(
        &dir,
        "items.json",
        &ImportedCollection {
            collection,
            requests: vec![item],
            groups: Vec::new(),
        },
    );
    let rows = dir.path().join("rows.json");
    std::fs::write(&rows, r#"[{"id":"a","q":"one"},{"id":"b","q":"two"}]"#).unwrap();
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &file,
        "--json-file-path",
        &rows.to_string_lossy(),
        "--var",
        &format!("base={base}"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 2, "{wire:?}");
    assert!(wire[0].starts_with("GET /items/a?q=one "), "{}", wire[0]);
    assert!(wire[1].starts_with("GET /items/b?q=two "), "{}", wire[1]);

    let output = cli(&[
        "run",
        &file,
        "--json-file-path",
        &rows.to_string_lossy(),
        "--var",
        &format!("base={base}"),
        "--var",
        "id=cli",
        "--request",
        "Item",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 2, "{wire:?}");
    assert!(
        wire.iter().all(|h| h.starts_with("GET /items/cli?q=")),
        "--var wins over the data row: {wire:?}"
    );
}

#[test]
fn tags_filter_inherited_collection_folder_and_request_tags() {
    let dir = TempDir::new("cli-tags");
    let (mut collection, requests) = collection();
    collection.tags = vec!["base".into()];
    let mut fast = requests[0].clone();
    fast.name = "Fast".into();
    fast.id = "fast".into();
    fast.url = "{{base}}/fast".into();
    fast.group_id = Some("grp-tagged".into());
    fast.tags = vec!["fast".into()];
    let mut slow = requests[1].clone();
    slow.name = "Slow".into();
    slow.id = "slow".into();
    slow.url = "{{base}}/slow".into();
    slow.tags = vec!["slow".into()];
    let folder = Group {
        description: String::new(),
        id: "grp-tagged".into(),
        parent_id: collection.id.clone(),
        parent_is_collection: true,
        name: "Tagged".into(),
        sort_order: 0,
        variables: Vec::new(),
        auth: None,
        tags: vec!["regression".into()],
        scripts: Default::default(),
    };
    let file = write_collection(
        &dir,
        "tagged.json",
        &ImportedCollection::from_parts(collection, &[folder], &[fast, slow]),
    );
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &file,
        "--tags",
        "fast",
        "--var",
        &format!("base={base}"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 1);
    assert!(wire[0].starts_with("GET /fast "), "{}", wire[0]);

    // The folder tag is inherited by the request inside it.
    let output = cli(&[
        "run",
        &file,
        "--tags",
        "regression",
        "--var",
        &format!("base={base}"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 1);
    assert!(wire[0].starts_with("GET /fast "), "{}", wire[0]);

    // Excluding the slow tag leaves only Fast.
    let output = cli(&[
        "run",
        &file,
        "--exclude-tags",
        "slow",
        "--var",
        &format!("base={base}"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 1);
    assert!(wire[0].starts_with("GET /fast "), "{}", wire[0]);

    let output = cli(&[
        "run",
        &file,
        "--tags",
        "nothing",
        "--var",
        &format!("base={base}"),
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("no requests match the tag filters"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn junit_and_html_reports_are_written() {
    let dir = TempDir::new("cli-reports");
    let file = collection_file(&dir);
    let (base, server) = serve();
    let junit = dir.path().join("report.xml");
    let html = dir.path().join("report.html");

    let output = cli(&[
        "run",
        &file,
        "--var",
        &format!("base={base}"),
        "--reporter-junit",
        &junit.to_string_lossy(),
        "--reporter-html",
        &html.to_string_lossy(),
    ]);

    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert_eq!(heads(&server).len(), 2);
    let xml = std::fs::read_to_string(&junit).unwrap();
    assert!(
        xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"),
        "{xml}"
    );
    assert!(xml.contains("tests=\"2\" failures=\"1\""), "{xml}");
    assert!(xml.contains("name=\"Healthy\""), "{xml}");
    assert!(xml.contains("<failure message=\"HTTP 500\""), "{xml}");
    let page = std::fs::read_to_string(&html).unwrap();
    assert!(page.contains("<!DOCTYPE html>"), "{page}");
    assert!(page.contains("<style>"), "styles are inline");
    assert!(page.contains("Broken"), "{page}");
    assert!(page.contains("HTTP 500"), "{page}");
    assert!(!page.contains("<script"), "self-contained, no scripts");
}

#[test]
fn parallel_runs_iterations_and_keeps_a_deterministic_report() {
    let dir = TempDir::new("cli-parallel");
    let file = collection_file(&dir);
    let (base, server) = serve();
    let json_path = dir.path().join("report.json");

    let output = cli(&[
        "run",
        &file,
        "--iteration-count",
        "3",
        "--parallel",
        "--concurrency",
        "2",
        "--var",
        &format!("base={base}"),
        "--reporter-json",
        &json_path.to_string_lossy(),
        "--json",
    ]);

    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert_eq!(heads(&server).len(), 6);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let order: Vec<(u64, &str)> = report["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["iteration"].as_u64().unwrap(),
                r["name"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        order,
        [
            (1, "Healthy"),
            (1, "Broken"),
            (2, "Healthy"),
            (2, "Broken"),
            (3, "Healthy"),
            (3, "Broken"),
        ]
    );
    let on_disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(on_disk["total"], 6);
    assert_eq!(on_disk["iterations"].as_array().unwrap().len(), 3);
}

#[test]
fn bad_data_files_and_report_paths_are_usage_errors() {
    let dir = TempDir::new("cli-data-errors");
    let file = collection_file(&dir);
    let bad_csv = dir.path().join("bad.csv");
    std::fs::write(&bad_csv, "a,b\n1,2,3\n").unwrap();
    let output = cli(&["run", &file, "--csv-file-path", &bad_csv.to_string_lossy()]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("CSV row 2 has 3 fields"),
        "{}",
        stderr(&output)
    );

    let bad_json = dir.path().join("bad.json");
    std::fs::write(&bad_json, r#"{"a":1}"#).unwrap();
    let output = cli(&[
        "run",
        &file,
        "--json-file-path",
        &bad_json.to_string_lossy(),
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("JSON data must be an array of objects"),
        "{}",
        stderr(&output)
    );

    let empty = dir.path().join("empty.csv");
    std::fs::write(&empty, "a,b\n").unwrap();
    let output = cli(&["run", &file, "--csv-file-path", &empty.to_string_lossy()]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("has no data rows"),
        "{}",
        stderr(&output)
    );

    let output = cli(&["run", &file, "--csv-file-path", "/no/such/file.csv"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("cannot read /no/such/file.csv"),
        "{}",
        stderr(&output)
    );

    let (base, server) = serve();
    let output = cli(&[
        "run",
        &file,
        "--var",
        &format!("base={base}"),
        "--reporter-json",
        "/no/such/dir/report.json",
    ]);
    heads(&server);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("cannot write /no/such/dir/report.json"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn dotenv_loads_relative_to_the_collection_and_process_env_reads_os() {
    let dir = TempDir::new("cli-dotenv");
    let (base, server) = serve();
    let host = base.trim_start_matches("http://");
    let (mut collection, requests) = collection();
    collection.settings = Some(Box::new(CollectionSettings {
        env_file: ".env".into(),
        ..CollectionSettings::default()
    }));
    let mut req = requests[0].clone();
    req.name = "From dotenv".into();
    req.url = "http://{{dotenv_host}}/dotenv".into();
    req.headers = vec![
        header("X-Token", "{{token}}"),
        header("X-Path", "{{process.env.RUSTMAN_CLI_OS_VAR}}"),
    ];
    let file = write_collection(
        &dir,
        "dotenv.json",
        &ImportedCollection {
            collection,
            requests: vec![req],
            groups: Vec::new(),
        },
    );
    std::fs::write(
        dir.path().join(".env"),
        format!("dotenv_host={host}\ntoken=\"from dotenv\"\nRUSTMAN_CLI_OS_VAR=from-dotenv\n"),
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_rustman-cli"))
        .args(["run", &file, "--json"])
        .env("RUSTMAN_CLI_OS_VAR", "from-os")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 1);
    let lower = wire[0].to_ascii_lowercase();
    assert!(lower.contains("x-token: from dotenv"), "{wire:?}");
    assert!(
        lower.contains("x-path: from-os"),
        "process.env reads OS env: {wire:?}"
    );

    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let printed = serde_json::to_string(&report).unwrap();
    assert!(
        !printed.contains("from dotenv"),
        "secret knows how to leak: {printed}"
    );
    assert!(
        report["requests"][0]["url"]
            .as_str()
            .unwrap()
            .starts_with("http://****/dotenv")
    );
}

#[test]
fn saved_secret_variables_are_masked_in_cli_reports() {
    let dir = TempDir::new("cli-secret-mask");
    let (base, server) = serve();
    let mut collection = Collection::new("Shop".into());
    collection.id = "col-cli".into();
    let mut token = EnvVariable::new("token".into(), "top-secret-token".into());
    token.secret = true;
    collection.variables = vec![token];
    let mut req = request(
        &collection,
        "Leak top-secret-token",
        "/ok?token={{token}}",
        0,
    );
    req.url = format!("{base}/ok?token={{{{token}}}}");
    let env = AppEnvironment {
        id: "env".into(),
        name: "Local".into(),
        variables: vec![EnvVariable::new("unused".into(), "x".into())],
        is_active: false,
        color: None,
        parent_id: None,
    };
    SqliteStore::open(dir.path())
        .unwrap()
        .apply(&[
            Change::PutCollection(collection),
            Change::PutRequest(Box::new(req)),
            Change::PutEnvironment(env),
        ])
        .unwrap();

    let json_out = dir.path().join("report.json");
    let html_out = dir.path().join("report.html");
    let junit_out = dir.path().join("report.xml");
    let output = cli(&[
        "run",
        "Shop",
        "--data-dir",
        &dir.path().to_string_lossy(),
        "--json",
        "--reporter-json",
        &json_out.to_string_lossy(),
        "--reporter-html",
        &html_out.to_string_lossy(),
        "--reporter-junit",
        &junit_out.to_string_lossy(),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    heads(&server);
    for text in [
        stdout(&output),
        std::fs::read_to_string(&json_out).unwrap(),
        std::fs::read_to_string(&html_out).unwrap(),
        std::fs::read_to_string(&junit_out).unwrap(),
    ] {
        assert!(
            !text.contains("top-secret-token"),
            "a secret value leaked: {text}"
        );
        assert!(text.contains("****"), "{text}");
    }
}

#[test]
fn dotenv_for_a_saved_collection_loads_from_the_data_directory() {
    let dir = TempDir::new("cli-store-dotenv");
    let (base, server) = serve();
    let host = base.trim_start_matches("http://");
    let mut collection = Collection::new("Shop".into());
    collection.id = "col-store-dotenv".into();
    collection.settings = Some(Box::new(CollectionSettings {
        env_file: ".env".into(),
        ..CollectionSettings::default()
    }));
    let mut req = request(&collection, "Dotenv", "/dotenv", 0);
    req.url = "http://{{env_host}}/dotenv".into();
    SqliteStore::open(dir.path())
        .unwrap()
        .apply(&[
            Change::PutCollection(collection),
            Change::PutRequest(Box::new(req)),
        ])
        .unwrap();
    std::fs::write(dir.path().join(".env"), format!("env_host={host}\n")).unwrap();

    let output = cli(&[
        "run",
        "Shop",
        "--data-dir",
        &dir.path().to_string_lossy(),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 1);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["requests"][0]["url"]
            .as_str()
            .unwrap()
            .starts_with("http://****/dotenv"),
        "{report}"
    );
}

#[test]
fn dotenv_absolute_path_is_used_as_written() {
    let dir = TempDir::new("cli-dotenv-abs");
    let env_dir = TempDir::new("cli-dotenv-abs-file");
    let (base, server) = serve();
    let host = base.trim_start_matches("http://");
    let env_path = env_dir.path().join("shared.env");
    std::fs::write(&env_path, format!("env_host={host}\n")).unwrap();
    let (mut collection, requests) = collection();
    collection.settings = Some(Box::new(CollectionSettings {
        env_file: env_path.to_string_lossy().into_owned(),
        ..CollectionSettings::default()
    }));
    let mut req = requests[0].clone();
    req.url = "http://{{env_host}}/dotenv".into();
    let file = write_collection(
        &dir,
        "dotenv.json",
        &ImportedCollection {
            collection,
            requests: vec![req],
            groups: Vec::new(),
        },
    );

    let output = cli(&["run", &file, "--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(heads(&server).len(), 1);
}

#[test]
fn docs_writes_standalone_html_with_descriptions_examples_and_no_secrets() {
    let dir = TempDir::new("cli-docs-file");
    let (mut collection, _) = collection();
    collection.description = "Shop collection description".into();
    let mut item = request(&collection, "List items", "/items", 0);
    item.description = "Lists every item".into();
    item.url = "https://user:hunter2@api.example/items?api_key=query-secret&page=1".into();
    item.headers = vec![header("Authorization", "Bearer literal-secret")];
    item.examples = vec![ResponseExample::new(
        "Happy path".into(),
        SavedRequestSnapshot::from(&item),
        ExampleResponse {
            status: 200,
            status_text: "OK".into(),
            headers: vec![
                ("Set-Cookie".into(), "sid=cookie-secret".into()),
                ("Content-Type".into(), "application/json".into()),
            ],
            body: "{\"items\":[]}".into(),
            body_is_binary: false,
            size: 12,
        },
    )];
    let file = dir.path().join("docs-source.json");
    let imported = ImportedCollection {
        collection,
        requests: vec![item],
        groups: Vec::new(),
    };
    std::fs::write(
        &file,
        native_export(
            &imported,
            ExportOptions {
                include_secrets: true,
            },
        ),
    )
    .unwrap();
    let out = dir.path().join("shop.html");

    let output = cli(&[
        "docs",
        &file.to_string_lossy(),
        "--out",
        &out.to_string_lossy(),
        "--title",
        "Shop API",
    ]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let html = std::fs::read_to_string(&out).unwrap();
    assert!(html.starts_with("<!doctype html>"), "standalone document");
    assert!(html.contains("<title>Shop API</title>"));
    assert!(html.contains("Shop collection description"));
    assert!(html.contains("Lists every item"));
    assert!(html.contains("Happy path"));
    assert!(html.contains("200 OK"));
    assert!(html.contains("Content-Type"));
    assert!(html.contains("***"));
    for secret in ["hunter2", "query-secret", "literal-secret", "cookie-secret"] {
        assert!(!html.contains(secret), "docs leaked {secret:?}");
    }
    assert!(html.contains("id=\"docs-data\""));
}

#[test]
fn docs_reads_a_saved_collection_and_lists_environment_names_only() {
    let dir = TempDir::new("cli-docs-saved");
    let mut collection = Collection::new("Shop".into());
    collection.description = "Saved shop description".into();
    let mut item = request(&collection, "List items", "/items", 0);
    item.description = "Saved request description".into();
    item.examples.push(ResponseExample::new(
        "Saved example".into(),
        SavedRequestSnapshot::from(&item),
        ExampleResponse {
            status: 201,
            status_text: "Created".into(),
            headers: Vec::new(),
            body: "{\"created\":true}".into(),
            body_is_binary: false,
            size: 16,
        },
    ));
    let env = AppEnvironment {
        id: "env-staging".into(),
        name: "Staging".into(),
        variables: vec![EnvVariable::new("base".into(), "env-secret-value".into())],
        is_active: false,
        color: None,
        parent_id: None,
    };
    SqliteStore::open(dir.path())
        .unwrap()
        .apply(&[
            Change::PutCollection(collection),
            Change::PutRequest(Box::new(item)),
            Change::PutEnvironment(env),
        ])
        .unwrap();
    let out = dir.path().join("saved.html");

    let output = cli(&[
        "docs",
        "Shop",
        "--data-dir",
        &dir.path().to_string_lossy(),
        &format!("--out={}", out.display()),
    ]);

    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let html = std::fs::read_to_string(&out).unwrap();
    assert!(
        html.contains("<title>Shop</title>"),
        "default title is the collection name"
    );
    assert!(html.contains("Saved shop description"));
    assert!(html.contains("Saved request description"));
    assert!(html.contains("Saved example"));
    assert!(html.contains("201 Created"));
    assert!(html.contains("Staging"));
    assert!(html.contains("base"));
    assert!(
        !html.contains("env-secret-value"),
        "environment values stay out"
    );
}

#[test]
fn docs_names_bad_sources_and_missing_output() {
    let dir = TempDir::new("cli-docs-errors");
    let out = dir.path().join("docs.html");
    let output = cli(&[
        "docs",
        "Shop",
        "--data-dir",
        &dir.path().to_string_lossy(),
        "--out",
        &out.to_string_lossy(),
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("no saved Rustman data"),
        "{}",
        stderr(&output)
    );
    assert!(!out.exists());

    let output = cli(&["docs", "Shop"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("missing --out <FILE>"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_collection_s_pre_and_post_request_scripts_run() {
    use rustman_core::domain::collection::{CollectionScripts, CollectionSettings};

    let dir = TempDir::new("cli-collection-scripts");
    let (base, server) = serve();
    let (mut collection, mut requests) = collection();
    collection.settings = Some(Box::new(CollectionSettings {
        scripts: CollectionScripts {
            pre_request:
                "set_env(\"token\", \"from-collection\")\nset_header(\"X-Collection\", \"yes\")"
                    .into(),
            ..CollectionScripts::default()
        },
        tests: "test(\"collection test\", response.status == 200)".into(),
        ..CollectionSettings::default()
    }));
    let mut req = requests.remove(0);
    req.name = "One".into();
    req.url = "{{base}}/one".into();
    req.headers.clear();
    req.test_script = "test(\"status is 200\", response.status == 200)".into();
    let file = write_collection(
        &dir,
        "scripted-collection.json",
        &ImportedCollection {
            collection,
            requests: vec![req],
            groups: Vec::new(),
        },
    );

    let output = cli(&["run", &file, "--var", &format!("base={base}"), "--json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 1);
    let lower = wire[0].to_ascii_lowercase();
    assert!(
        lower.contains("x-collection: yes"),
        "collection pre-request sets a header: {}",
        wire[0]
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let tests = report["requests"][0]["tests"].as_array().unwrap();
    assert!(
        tests
            .iter()
            .any(|t| t["name"] == "collection test" && t["passed"] == true),
        "{tests:?}"
    );
    assert!(
        tests
            .iter()
            .any(|t| t["name"] == "status is 200" && t["passed"] == true),
        "{tests:?}"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn folder_scripts_flow_and_runner_control_work_in_a_cli_run() {
    use rustman_core::domain::collection::{CollectionScripts, ScriptFlow};
    use rustman_core::domain::model::Scripts;

    let dir = TempDir::new("cli-folder-scripts");
    let (base, server) = serve();
    let (mut collection, _) = collection();
    collection.variables = vec![EnvVariable::new("tenant".into(), "old".into())];
    collection.settings = Some(Box::new(CollectionSettings {
        scripts: CollectionScripts {
            pre_request: "set_header(\"X-Collection-Pre\", \"1\")".into(),
            ..CollectionScripts::default()
        },
        tests: "test(\"collection test\", true)".into(),
        script_flow: ScriptFlow::Sequential,
        ..CollectionSettings::default()
    }));

    let mut skip = request(&collection, "Skip Me", "/skip", 0);
    skip.pre_request_script = "skip_request()".into();
    let mut jump = request(&collection, "Jump", "/jump", 1);
    jump.test_script =
        "set_collection_var(\"tenant\", \"changed\")\nset_next_request(\"Last\")".into();
    let never = request(&collection, "Never", "/never", 2);
    let mut last = request(&collection, "Last", "/last", 3);
    last.group_id = Some("grp".into());
    last.test_script = "test(\"request sees folder\", env(\"tenant\") == \"changed\")".into();

    let mut folder = Group::new(collection.id.clone(), true, "Folder".into(), 0);
    folder.id = "grp".into();
    folder.scripts = Scripts {
        pre_request: "set_header(\"X-Folder\", \"yes\")".into(),
        post_response: "test(\"folder post\", true)".into(),
        test: "test(\"folder test\", env(\"tenant\") == \"changed\")".into(),
    };
    let file = write_collection(
        &dir,
        "scripted.json",
        &ImportedCollection::from_parts(collection, &[folder], &[skip, jump, never, last]),
    );

    let output = cli(&["run", &file, "--json", "--var", &format!("base={base}")]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 2, "{wire:?}");
    assert!(wire[0].starts_with("GET /jump "), "{}", wire[0]);
    assert!(wire[1].starts_with("GET /last "), "{}", wire[1]);
    assert!(
        wire[1].to_ascii_lowercase().contains("x-folder: yes"),
        "{}",
        wire[1]
    );
    assert!(
        wire.iter()
            .all(|h| h.to_ascii_lowercase().contains("x-collection-pre: 1")),
        "{wire:?}"
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        (
            report["total"].as_u64(),
            report["skipped"].as_u64(),
            report["failed"].as_u64()
        ),
        (Some(3), Some(1), Some(0))
    );
    let requests = report["requests"].as_array().unwrap();
    let names: Vec<&str> = requests
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Skip Me", "Jump", "Last"]);
    assert_eq!(requests[0]["skipped"], true);
    assert_eq!(requests[0]["skip_reason"], "script");
    assert!(requests[1].get("skip_reason").is_none());
    let tests: Vec<(&str, bool)> = requests[2]["tests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["name"].as_str().unwrap(), t["passed"].as_bool().unwrap()))
        .collect();
    assert_eq!(
        tests,
        [
            ("folder post", true),
            ("collection test", true),
            ("folder test", true),
            ("request sees folder", true),
        ],
        "sequential flow orders collection, folder and request scripts per phase"
    );

    let output = cli(&[
        "run",
        &file,
        "--request",
        "Skip Me",
        "--var",
        &format!("base={base}"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(
        heads(&server).is_empty(),
        "a script-skipped request is never sent"
    );
    let printed = stdout(&output);
    assert!(printed.contains("skipped (script)"), "{printed}");
    assert!(
        printed.ends_with("1 request, 1 skipped, 0 failed\n"),
        "{printed}"
    );
}

#[test]
fn iteration_data_is_available_to_cli_scripts() {
    let dir = TempDir::new("cli-script-iteration-data");
    let (base, server) = serve();
    let (collection, _) = collection();
    let mut item = request(&collection, "Row", "/rows/{{id}}", 0);
    item.test_script = "test(\"row data\", iteration_data().id == \"7\")".into();
    let file = write_collection(
        &dir,
        "rows.json",
        &ImportedCollection {
            collection,
            requests: vec![item],
            groups: Vec::new(),
        },
    );
    let csv = dir.path().join("rows.csv");
    std::fs::write(&csv, "id\n7\n").unwrap();

    let output = cli(&[
        "run",
        &file,
        "--csv-file-path",
        &csv.to_string_lossy(),
        "--json",
        "--var",
        &format!("base={base}"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let wire = heads(&server);
    assert_eq!(wire.len(), 1);
    assert!(wire[0].starts_with("GET /rows/7 "), "{}", wire[0]);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let tests = report["requests"][0]["tests"].as_array().unwrap();
    assert_eq!(tests[0]["name"], "row data", "{tests:?}");
    assert_eq!(tests[0]["passed"], true, "{tests:?}");
}

#[test]
fn a_bruno_project_directory_runs_and_uses_its_variables() {
    let dir = TempDir::new("cli-bruno-dir");
    let (base, server) = serve();
    std::fs::write(
        dir.path().join("bruno.json"),
        r#"{"version":"1","name":"Bruno Shop","type":"collection"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("collection.bru"),
        format!("vars:pre-request {{\n  base: {base}\n  token: from-bruno\n}}\n"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("ping.bru"),
        "meta {\n  name: Ping\n  type: http\n  seq: 1\n}\n\nget {\n  url: {{base}}/ok\n}\n\nheaders {\n  X-Token: {{token}}\n}\n",
    )
    .unwrap();
    let dir_arg = dir.path().to_string_lossy().into_owned();

    let output = cli(&["run", &dir_arg]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(stdout(&output).contains("GET Ping"), "{}", stdout(&output));

    let output = cli(&["run", &dir_arg, "--var", "token=override"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));

    let heads: Vec<String> = heads(&server)
        .iter()
        .map(|h| h.to_ascii_lowercase())
        .collect();
    assert!(heads[0].starts_with("get /ok "), "{heads:?}");
    assert!(heads[0].contains("x-token: from-bruno"), "{heads:?}");
    assert!(heads[1].contains("x-token: override"), "{heads:?}");

    let empty = TempDir::new("cli-bruno-empty");
    let output = cli(&["run", &empty.path().to_string_lossy()]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(stderr(&output).contains("Bruno"), "{}", stderr(&output));
}
