//! Importing Bruno folder projects in bulk and refreshing them from disk.

use crate::app::AppState;
use crate::message::{ImportMsg, Message, RefreshMsg};
use crate::state::source::RefreshPhase;
use crate::test_support::TempDir;

fn write(path: std::path::PathBuf, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn classic_request(name: &str, url: &str) -> String {
    format!(
        "meta {{\n  name: {name}\n  type: http\n  seq: 1\n}}\n\nget {{\n  url: {url}\n  body: none\n  auth: none\n}}\n"
    )
}

fn app(label: &str) -> (AppState, TempDir) {
    let dir = TempDir::new(label);
    (crate::app::boot::load(dir.path().to_path_buf()), dir)
}

fn send(state: &mut AppState, message: Message) {
    let task = crate::app::update::update(state, message);
    crate::app::settle(state, task);
}

fn import_folder(state: &mut AppState, path: &std::path::Path) {
    let outcome = crate::services::source::import_bruno_folder(path).expect("Bruno folder imports");
    send(
        state,
        Message::Import(ImportMsg::CollectionsImported(outcome)),
    );
}

fn refresh(state: &mut AppState, msg: RefreshMsg) {
    send(state, Message::Import(ImportMsg::Refresh(msg)));
}

fn names(state: &AppState, collection: &str) -> Vec<String> {
    let mut names: Vec<String> = state.requests[collection]
        .iter()
        .map(|r| r.name.clone())
        .collect();
    names.sort();
    names
}

fn request<'a>(
    state: &'a AppState,
    collection: &str,
    name: &str,
) -> &'a crate::domain::collection::SavedRequest {
    state.requests[collection]
        .iter()
        .find(|r| r.name == name)
        .expect(name)
}

#[test]
fn a_parent_folder_imports_every_bruno_project_and_records_its_folder() {
    let source = TempDir::new("bruno-parent-source");
    let root = source.path();
    write(
        root.join("shops/bruno.json"),
        r#"{"version":"1","name":"Shops"}"#,
    );
    write(
        root.join("shops/list.bru"),
        &classic_request("List shops", "{{base}}/shops"),
    );
    write(
        root.join("billing/opencollection.yml"),
        "opencollection: 1.0.0\ninfo:\n  name: Billing\n",
    );
    write(
        root.join("billing/charge.yml"),
        "info:\n  name: Charge\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: https://billing.test/charge\n",
    );
    write(root.join("notes.txt"), "not a project");
    // A broken sibling is named in a warning; the valid projects still import.
    write(root.join("broken/bruno.json"), "{not-json");

    let (mut state, _dir) = app("bruno-parent-state");
    import_folder(&mut state, root);

    assert_eq!(state.collections.len(), 2);
    let shops = state.collections.iter().find(|c| c.name == "Shops").unwrap();
    let billing = state.collections.iter().find(|c| c.name == "Billing").unwrap();
    let shops_folder = root.join("shops").to_string_lossy().into_owned();
    let billing_folder = root.join("billing").to_string_lossy().into_owned();

    let shops_source = shops.source.as_ref().expect("the folder is recorded");
    assert_eq!(shops_source.local_folder.as_deref(), Some(shops_folder.as_str()));
    assert_eq!(shops_source.format, "Bruno collection");
    assert!(shops_source.url.is_empty());
    let billing_source = billing.source.as_ref().expect("the folder is recorded");
    assert_eq!(billing_source.local_folder.as_deref(), Some(billing_folder.as_str()));
    assert_eq!(billing_source.format, "OpenCollection YAML");

    assert_eq!(state.requests[&shops.id].len(), 1);
    assert_eq!(state.requests[&shops.id][0].name, "List shops");
    assert_eq!(state.requests[&billing.id].len(), 1);
    assert_eq!(state.requests[&billing.id][0].name, "Charge");
    let status = state.status_message.as_deref().unwrap();
    assert!(status.contains("Imported 2 requests"), "{status}");
    assert!(status.contains("Skipped broken"), "{status}");

    let stored = crate::services::storage::get_collections(&state.db()).unwrap();
    let stored_shops = stored.iter().find(|c| c.name == "Shops").unwrap();
    assert_eq!(
        stored_shops.source.as_ref().unwrap().local_folder.as_deref(),
        Some(shops_folder.as_str()),
        "the recorded folder is saved with the collection"
    );
}

#[test]
fn bruno_collection_variables_land_in_each_collection_not_in_global_environments() {
    let source = TempDir::new("bruno-vars-source");
    let root = source.path();
    write(
        root.join("alpha/bruno.json"),
        r#"{"version":"1","name":"Alpha"}"#,
    );
    write(
        root.join("alpha/collection.bru"),
        "vars:pre-request {\n  base: https://alpha.test\n  tenant: alpha\n}\n",
    );
    write(
        root.join("alpha/ping.bru"),
        &classic_request("Ping alpha", "{{base}}/{{tenant}}"),
    );
    write(
        root.join("beta/opencollection.yml"),
        "opencollection: 1.0.0\ninfo:\n  name: Beta\nrequest:\n  variables:\n    - name: base\n      value: https://beta.test\n",
    );
    write(
        root.join("beta/health.yml"),
        "info:\n  name: Health\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: '{{base}}/health'\n",
    );

    let (mut state, dir) = app("bruno-vars-state");
    import_folder(&mut state, root);

    let vars = |state: &AppState, name: &str| -> Vec<(String, String)> {
        let collection = state
            .collections
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("missing collection {name}"));
        collection
            .variables
            .iter()
            .map(|v| (v.key.clone(), v.value.clone()))
            .collect()
    };
    let expected_alpha = [
        ("base".to_owned(), "https://alpha.test".to_owned()),
        ("tenant".to_owned(), "alpha".to_owned()),
    ];
    let expected_beta = [("base".to_owned(), "https://beta.test".to_owned())];
    assert_eq!(vars(&state, "Alpha"), expected_alpha);
    assert_eq!(vars(&state, "Beta"), expected_beta);
    assert!(
        state.environments.is_empty(),
        "Bruno collection vars must not create global environments: {:?}",
        state.environments.iter().map(|e| &e.name).collect::<Vec<_>>()
    );

    let _ = state.db();
    let reloaded = crate::app::boot::load(dir.path().to_path_buf());
    assert!(reloaded.environments.is_empty());
    assert_eq!(vars(&reloaded, "Alpha"), expected_alpha);
    assert_eq!(vars(&reloaded, "Beta"), expected_beta);
}

#[test]
fn refreshing_a_bruno_folder_updates_collection_vars_and_keeps_locally_secret_ones() {
    let source = TempDir::new("bruno-vars-refresh-source");
    let project = source.path().join("Vars");
    write(project.join("bruno.json"), r#"{"version":"1","name":"Vars"}"#);
    write(
        project.join("collection.bru"),
        "vars:pre-request {\n  base: https://old.test\n}\n",
    );
    write(
        project.join("ping.bru"),
        &classic_request("Ping", "{{base}}/ping"),
    );

    let (mut state, dir) = app("bruno-vars-refresh-state");
    import_folder(&mut state, &project);
    let id = state.collections[0].id.clone();
    let base_id = state.collections[0].variables[0].id.clone();
    let mut local_secret = crate::domain::environment::EnvVariable::new("api_key".into(), "s3cret".into());
    local_secret.secret = true;
    state.collections[0].variables.push(local_secret);

    write(
        project.join("collection.bru"),
        "vars:pre-request {\n  base: https://new.test\n  extra: added\n}\n",
    );
    refresh(&mut state, RefreshMsg::Asked(id));
    let Some(RefreshPhase::Ready { summary, .. }) = state.refresh.as_ref().map(|r| &r.phase) else {
        panic!("expected a summary, got {:?}", state.refresh.as_ref().map(|r| &r.phase));
    };
    assert!(summary.collection_vars_changed);
    assert_eq!(summary.details(), ["Collection Vars changed"]);

    refresh(&mut state, RefreshMsg::Confirmed);
    let vars = |state: &AppState| -> Vec<(String, String, String, bool)> {
        state.collections[0]
            .variables
            .iter()
            .map(|v| (v.id.clone(), v.key.clone(), v.value.clone(), v.secret))
            .collect()
    };
    let refreshed = vars(&state);
    assert_eq!(refreshed.len(), 3, "{refreshed:?}");
    assert_eq!(refreshed[0], (base_id.clone(), "base".into(), "https://new.test".into(), false));
    assert_eq!(refreshed[1].1, "extra");
    assert_eq!(refreshed[1].2, "added");
    assert_eq!(refreshed[2].1, "api_key");
    assert_eq!(refreshed[2].2, "s3cret");
    assert!(refreshed[2].3);

    let _ = state.db();
    let reloaded = crate::app::boot::load(dir.path().to_path_buf());
    assert_eq!(vars(&reloaded), refreshed);
}

#[test]
fn a_folder_without_bruno_projects_is_refused() {
    let source = TempDir::new("bruno-no-project");
    std::fs::write(source.path().join("notes.txt"), "not a project").unwrap();
    let err = crate::services::source::import_bruno_folder(source.path()).unwrap_err();
    assert!(err.starts_with("No Bruno projects found"), "{err}");
    let err = crate::services::source::import_bruno_folder(&source.path().join("missing")).unwrap_err();
    assert!(err.contains("Not a directory"), "{err}");
}

#[test]
fn refreshing_a_recorded_bruno_folder_shows_changes_and_keeps_local_secrets() {
    let source = TempDir::new("bruno-refresh-source");
    let project = source.path().join("Shop");
    write(
        project.join("bruno.json"),
        r#"{"version":"1","name":"Shop"}"#,
    );
    write(
        project.join("list.bru"),
        &classic_request("List items", "{{base}}/items"),
    );
    write(
        project.join("old.bru"),
        &classic_request("Old", "{{base}}/old"),
    );

    let (mut state, _dir) = app("bruno-refresh-state");
    import_folder(&mut state, &project);
    let id = state.collections[0].id.clone();
    let folder = project.to_string_lossy().into_owned();
    assert_eq!(
        state.collections[0].source.as_ref().unwrap().local_folder.as_deref(),
        Some(folder.as_str())
    );

    let list = state.requests.get_mut(&id).unwrap().iter_mut().find(|r| r.name == "List items").unwrap();
    list.auth_type = crate::domain::request::AuthType::Bearer;
    list.bearer_token = "s3cret".into();
    let list_id = list.id.clone();
    let list = list.clone();
    state.tabs.open_request(&list);

    write(
        project.join("list.bru"),
        &classic_request("List all items", "{{base}}/items"),
    );
    std::fs::remove_file(project.join("old.bru")).unwrap();
    write(
        project.join("new.bru"),
        &classic_request("New", "{{base}}/new"),
    );

    refresh(&mut state, RefreshMsg::Asked(id.clone()));
    let Some(RefreshPhase::Ready { summary, .. }) = state.refresh.as_ref().map(|r| &r.phase) else {
        panic!("expected a summary, got {:?}", state.refresh.as_ref().map(|r| &r.phase));
    };
    assert_eq!(summary.counts(), "1 added, 1 changed, 1 removed");
    assert_eq!(names(&state, &id), ["List items", "Old"], "nothing replaced before the go-ahead");

    refresh(&mut state, RefreshMsg::Confirmed);

    assert!(state.refresh.is_none());
    assert_eq!(names(&state, &id), ["List all items", "New"]);
    let refreshed = request(&state, &id, "List all items");
    assert_eq!(refreshed.id, list_id, "matched by its method and path");
    assert_eq!(
        (&refreshed.auth_type, refreshed.bearer_token.as_str()),
        (&crate::domain::request::AuthType::Bearer, "s3cret"),
        "the local secret stays"
    );
    assert_eq!(
        state.collections[0].source.as_ref().unwrap().local_folder.as_deref(),
        Some(folder.as_str()),
        "the folder stays recorded"
    );
    assert_eq!(
        state.status_message.as_deref(),
        Some("Refreshed “Shop”: 1 added, 1 changed, 1 removed")
    );
}

#[test]
fn refreshing_an_unchanged_bruno_folder_is_up_to_date_and_updates_last_synced() {
    let source = TempDir::new("bruno-unchanged-source");
    let project = source.path().join("Same");
    write(project.join("bruno.json"), r#"{"version":"1","name":"Same"}"#);
    write(
        project.join("ping.bru"),
        &classic_request("Ping", "https://same.test/ping"),
    );

    let (mut state, _dir) = app("bruno-unchanged-state");
    import_folder(&mut state, &project);
    let id = state.collections[0].id.clone();
    state.collections[0].source.as_mut().unwrap().fetched_at = 1;

    refresh(&mut state, RefreshMsg::Asked(id.clone()));
    assert!(
        matches!(state.refresh.as_ref().map(|r| &r.phase), Some(RefreshPhase::UpToDate)),
        "{:?}",
        state.refresh.as_ref().map(|r| &r.phase)
    );
    assert!(
        state.collections[0].source.as_ref().unwrap().fetched_at > 1,
        "last synced moves forward"
    );
    assert_eq!(names(&state, &id), ["Ping"]);

    refresh(&mut state, RefreshMsg::Closed);
    assert!(state.refresh.is_none());
}

#[test]
fn refreshing_a_missing_bruno_folder_says_so_and_keeps_the_collection() {
    let source = TempDir::new("bruno-missing-source");
    let project = source.path().join("Gone");
    write(project.join("bruno.json"), r#"{"version":"1","name":"Gone"}"#);
    write(
        project.join("ping.bru"),
        &classic_request("Ping", "https://gone.test/ping"),
    );

    let (mut state, _dir) = app("bruno-missing-state");
    import_folder(&mut state, &project);
    let id = state.collections[0].id.clone();
    let folder = project.to_string_lossy().into_owned();
    std::fs::remove_dir_all(&project).unwrap();

    refresh(&mut state, RefreshMsg::Asked(id.clone()));
    let Some(RefreshPhase::Failed(error)) = state.refresh.as_ref().map(|r| &r.phase) else {
        panic!("expected a failure, got {:?}", state.refresh.as_ref().map(|r| &r.phase));
    };
    assert!(error.contains(&folder), "{error}");
    assert_eq!(state.collections.len(), 1, "the collection stays here");

    refresh(&mut state, RefreshMsg::Closed);
    assert!(state.refresh.is_none());
}
