//! `rustman-cli` end to end: the built binary against a local server.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use rustman_core::domain::collection::{Collection, CollectionSettings, SavedRequest};
use rustman_core::domain::environment::{AppEnvironment, EnvVariable};
use rustman_core::domain::group::ImportedCollection;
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
    let mut raw = Vec::new();
    let mut buf = [0; 4096];
    let head = loop {
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0, "the client closed before sending a request head");
        raw.extend_from_slice(&buf[..n]);
        if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break String::from_utf8_lossy(&raw[..end]).into_owned();
        }
    };
    let (status, body) = if head.starts_with("GET /fail ") {
        ("500 Internal Server Error", "ok")
    } else if head.starts_with("POST /token ") {
        (
            "200 OK",
            r#"{"access_token":"cli-token","expires_in":3600}"#,
        )
    } else {
        ("200 OK", "ok")
    };
    heads.send(head).unwrap();
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(reply.as_bytes()).unwrap();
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
        id: "col-cli".into(),
        name: "Shop".into(),
        created_at: 0,
        source: None,
        variables: Vec::new(),
        settings: None,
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
        Change::AddGroup(folder),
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
            Change::AddGroup(folder),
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
