//! The storage ports over SQLite, and the thread that runs them.

use rustman_core::domain::collection::CollectionSource;
use rustman_core::domain::group::{Group, ImportedCollection};
use rustman_core::store::{Change, HistoryStore, SessionStore, Workspace, WorkspaceStore};
use rustman_store::{SqliteStore, StoreThread};
use rustman_testkit::{TempDir, as_written, environments, history_entry, sample_collection};
use serde::{Deserialize, Serialize};

fn store() -> SqliteStore {
    SqliteStore::open_in_memory().unwrap()
}

/// The changes that add `ic`, parents before children.
fn added(ic: &ImportedCollection) -> Vec<Change> {
    let mut changes = vec![Change::PutCollection(ic.collection.clone())];
    changes.extend(
        ic.all_groups()
            .into_iter()
            .map(|g| Change::AddGroup(Box::new(Group::from(g)))),
    );
    changes.extend(
        ic.all_requests()
            .into_iter()
            .map(|r| Change::PutRequest(Box::new(r.clone()))),
    );
    changes
}

fn ids<T>(items: &[T], id: impl Fn(&T) -> &str) -> Vec<&str> {
    items.iter().map(id).collect()
}

fn group_ids(ws: &Workspace) -> Vec<&str> {
    ids(&ws.groups, |g| g.id.as_str())
}

fn request_ids(ws: &Workspace) -> Vec<&str> {
    ids(&ws.requests, |r| r.id.as_str())
}

#[test]
fn a_workspace_written_as_changes_loads_back() {
    let mut store = store();
    let sample = sample_collection();
    let mut changes = added(&sample);
    changes.extend(environments().into_iter().map(Change::PutEnvironment));
    store.apply(&changes).unwrap();

    let ws = store.load_workspace().unwrap();

    assert_eq!(
        as_written(&ws.collections),
        as_written(&vec![sample.collection.clone()])
    );
    let mut requests: Vec<_> = sample.all_requests().into_iter().cloned().collect();
    requests.sort_by_key(|r| r.sort_order);
    assert_eq!(request_ids(&ws), ids(&requests, |r| r.id.as_str()));
    assert_eq!(ws.groups.len(), sample.all_groups().len());
    assert_eq!(ws.environments.len(), environments().len());
}

#[test]
fn collections_keep_manual_order_across_upserts_and_reorders() {
    let mut store = store();
    let sample = sample_collection().collection;
    let with_id = |id: &str, created_at: i64| {
        let mut collection = sample.clone();
        collection.id = id.into();
        collection.name = id.into();
        collection.created_at = created_at;
        collection
    };
    let mut a = with_id("a", 30);
    let b = with_id("b", 10);
    let c = with_id("c", 20);
    let collection_ids = |store: &SqliteStore| -> Vec<String> {
        store
            .load_workspace()
            .unwrap()
            .collections
            .into_iter()
            .map(|c| c.id)
            .collect()
    };

    store
        .apply(&[
            Change::PutCollection(a.clone()),
            Change::PutCollection(b.clone()),
        ])
        .unwrap();
    assert_eq!(collection_ids(&store), ["a", "b"]);

    a.name = "Renamed".into();
    store.apply(&[Change::PutCollection(a.clone())]).unwrap();
    assert_eq!(
        collection_ids(&store),
        ["a", "b"],
        "an upsert keeps its place"
    );
    assert_eq!(
        store.load_workspace().unwrap().collections[0].name,
        "Renamed"
    );

    store.apply(&[Change::PutCollection(c.clone())]).unwrap();
    assert_eq!(
        collection_ids(&store),
        ["a", "b", "c"],
        "a new collection appends"
    );

    store
        .apply(&[Change::ReorderCollections {
            ids: vec!["c".into(), "a".into(), "b".into()],
        }])
        .unwrap();
    assert_eq!(collection_ids(&store), ["c", "a", "b"]);
}

#[test]
fn a_collection_source_is_stored_set_and_cleared_with_the_collection() {
    let mut store = store();
    let mut collection = sample_collection().collection;
    store
        .apply(&[Change::PutCollection(collection.clone())])
        .unwrap();
    assert!(
        store.load_workspace().unwrap().collections[0]
            .source
            .is_none()
    );

    let source = CollectionSource {
        url: "https://{{host}}/openapi.yaml".into(),
        format: "OpenAPI spec".into(),
        fetched_at: 1_785_000_200_000,
        etag: Some("W/\"42\"".into()),
        last_modified: Some("Wed, 21 Oct 2026 07:28:00 GMT".into()),
        headers: vec![rustman_testkit::kv(
            "h1",
            "Authorization",
            "Bearer {{token}}",
            true,
        )],
        operations: [("req-get".to_owned(), "listProducts".to_owned())].into(),
        local_folder: None,
    };
    collection.source = Some(source.clone());
    store
        .apply(&[Change::PutCollection(collection.clone())])
        .unwrap();
    let loaded = store.load_workspace().unwrap().collections.remove(0);
    assert_eq!(loaded.source, Some(source), "an upsert sets the source");

    collection.source = None;
    store.apply(&[Change::PutCollection(collection)]).unwrap();
    assert!(
        store.load_workspace().unwrap().collections[0]
            .source
            .is_none()
    );
}

#[test]
fn every_kind_of_change_applies() {
    let mut store = store();
    let sample = sample_collection();
    store.apply(&added(&sample)).unwrap();
    let ws = store.load_workspace().unwrap();
    let (group, request) = (ws.groups[0].clone(), ws.requests[0].clone());
    let mut env = environments().remove(0);
    env.is_active = false;

    store
        .apply(&[
            Change::RenameCollection {
                id: sample.collection.id.clone(),
                name: "Renamed".into(),
            },
            Change::RenameGroup {
                id: group.id.clone(),
                name: "Folder".into(),
            },
            Change::PlaceGroup {
                id: group.id.clone(),
                parent_id: sample.collection.id.clone(),
                parent_is_collection: true,
                sort_order: 9,
            },
            Change::DeleteRequest {
                id: request.id.clone(),
            },
            Change::PutEnvironment(env.clone()),
            Change::ActivateEnvironment {
                id: Some(env.id.clone()),
            },
        ])
        .unwrap();

    let ws = store.load_workspace().unwrap();
    assert_eq!(ws.collections[0].name, "Renamed");
    let moved = ws.groups.iter().find(|g| g.id == group.id).unwrap();
    assert_eq!((moved.name.as_str(), moved.sort_order), ("Folder", 9));
    assert!(!request_ids(&ws).contains(&request.id.as_str()));
    assert!(
        ws.environments
            .iter()
            .find(|e| e.id == env.id)
            .unwrap()
            .is_active
    );

    store
        .apply(&[
            Change::DeleteGroup {
                id: group.id.clone(),
            },
            Change::DeleteEnvironment { id: env.id.clone() },
        ])
        .unwrap();
    let ws = store.load_workspace().unwrap();
    assert!(!group_ids(&ws).contains(&group.id.as_str()));
    assert!(ws.environments.iter().all(|e| e.id != env.id));

    store
        .apply(&[Change::DeleteCollection {
            id: sample.collection.id.clone(),
        }])
        .unwrap();
    let ws = store.load_workspace().unwrap();
    assert!(ws.collections.is_empty() && ws.groups.is_empty() && ws.requests.is_empty());
}

#[test]
fn a_failing_change_rolls_back_the_whole_batch() {
    let mut store = store();
    let sample = sample_collection();
    store
        .apply(&[Change::PutCollection(sample.collection.clone())])
        .unwrap();
    let group = Group::from(sample.all_groups()[0]);

    let err = store
        .apply(&[
            Change::AddGroup(Box::new(group.clone())),
            Change::AddGroup(Box::new(group)),
        ])
        .unwrap_err();

    assert!(err.to_string().contains("UNIQUE"), "{err}");
    let ws = store.load_workspace().unwrap();
    assert!(
        ws.groups.is_empty(),
        "the group added before the failure is gone"
    );
    assert_eq!(ws.collections.len(), 1);
    assert!(
        store.connection().is_autocommit(),
        "no transaction is left open"
    );
}

#[test]
fn history_through_the_port_is_newest_first_and_limited() {
    let mut store = store();
    for i in 0..3 {
        let mut entry = history_entry();
        entry.id = format!("hist-{i}");
        entry.timestamp = i;
        store.append_history(entry).unwrap();
    }
    let recent = store.recent_history(2).unwrap();
    assert_eq!(ids(&recent, |e| e.id.as_str()), ["hist-2", "hist-1"]);
    store.clear_history().unwrap();
    assert!(store.recent_history(10).unwrap().is_empty());
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Session {
    tabs: Vec<String>,
}

#[test]
fn the_session_through_the_port_round_trips() {
    let mut store = store();
    assert_eq!(store.load_session::<Session>().unwrap(), None);
    let session = Session {
        tabs: vec!["a".into()],
    };
    store.save_session(&session).unwrap();
    assert_eq!(store.load_session::<Session>().unwrap(), Some(session));
}

#[test]
fn a_store_on_disk_keeps_what_was_written() {
    let dir = TempDir::new("workspace-port");
    let sample = sample_collection();
    SqliteStore::open(dir.path())
        .unwrap()
        .apply(&added(&sample))
        .unwrap();
    let ws = SqliteStore::open(dir.path())
        .unwrap()
        .load_workspace()
        .unwrap();
    assert_eq!(ws.collections.len(), 1);
    assert_eq!(ws.requests.len(), sample.all_requests().len());
}

#[tokio::test]
async fn the_thread_runs_jobs_in_order_and_answers_each() {
    let thread = StoreThread::spawn(store()).unwrap();
    let sample = sample_collection();
    let changes = added(&sample);

    let write = thread.run(move |store| store.apply(&changes));
    let read = thread.run(|store| store.load_workspace());

    write.await.unwrap();
    assert_eq!(
        read.await.unwrap().collections.len(),
        1,
        "the read ran after the write"
    );
}

#[tokio::test]
async fn a_dropped_job_still_runs() {
    let thread = StoreThread::spawn(store()).unwrap();
    drop(thread.run(|store| store.append_history(history_entry())));
    let recent = thread.run(|store| store.recent_history(10)).await.unwrap();
    assert_eq!(recent.len(), 1);
}

#[tokio::test]
async fn after_a_job_panics_every_job_reports_the_thread_stopped() {
    let thread = StoreThread::spawn(store()).unwrap();
    let crashed = thread.run(|_| -> Result<(), _> { panic!("job bug") });
    assert!(crashed.await.is_err());
    let err = thread
        .run(|store| store.recent_history(1))
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "the storage thread has stopped");
}

#[test]
fn putting_a_collection_again_renames_it_and_its_requests_can_be_cleared() {
    let mut store = store();
    let sample = sample_collection();
    store.apply(&added(&sample)).unwrap();
    let mut renamed = sample.collection.clone();
    renamed.name = "Renamed".into();

    store
        .apply(&[
            Change::PutCollection(renamed),
            Change::DeleteRequestsIn {
                collection_id: sample.collection.id.clone(),
            },
        ])
        .unwrap();

    let ws = store.load_workspace().unwrap();
    assert_eq!(ws.collections.len(), 1);
    assert_eq!(ws.collections[0].name, "Renamed");
    assert_eq!(ws.collections[0].created_at, sample.collection.created_at);
    assert!(ws.requests.is_empty());
    assert!(
        !ws.groups.is_empty(),
        "groups are another change's business"
    );
}

#[test]
fn a_blocking_run_waits_for_the_answer() {
    let thread = StoreThread::spawn(store()).unwrap();
    thread
        .run_blocking(|store| store.append_history(history_entry()))
        .unwrap();
    let recent = thread
        .run_blocking(|store| store.recent_history(10))
        .unwrap();
    assert_eq!(recent.len(), 1);
}

#[test]
fn renaming_a_request_changes_only_its_name() {
    let mut store = store();
    let sample = sample_collection();
    store.apply(&added(&sample)).unwrap();
    let mut request = sample.all_requests()[0].clone();
    request.body = "x".repeat(5_000_000);
    store
        .apply(&[Change::PutRequest(Box::new(request.clone()))])
        .unwrap();

    let start = std::time::Instant::now();
    store
        .apply(&[Change::RenameRequest {
            id: request.id.clone(),
            name: "Renamed \"quoted\"".into(),
        }])
        .unwrap();
    let renaming = start.elapsed();

    let ws = store.load_workspace().unwrap();
    let renamed = ws.requests.iter().find(|r| r.id == request.id).unwrap();
    request.name = "Renamed \"quoted\"".into();
    assert_eq!(as_written(renamed), as_written(&request));
    eprintln!("renaming a request with a 5 MB body: {renaming:?}");
}

#[test]
fn group_auth_round_trips_and_survives_variable_edits() {
    use rustman_core::domain::collection::CollectionAuth;
    use rustman_core::domain::environment::EnvVariable;
    use rustman_core::domain::request::AuthType;

    let mut store = store();
    let sample = sample_collection();
    let group = Group::from(sample.all_groups().first().copied().unwrap());
    store.apply(&added(&sample)).unwrap();

    let auth = CollectionAuth {
        auth_type: AuthType::Bearer,
        bearer_token: "folder-token".into(),
        ..CollectionAuth::default()
    };
    store
        .apply(&[Change::SetGroupAuth {
            id: group.id.clone(),
            auth: Some(Box::new(auth.clone())),
        }])
        .unwrap();
    let ws = store.load_workspace().unwrap();
    assert_eq!(ws.groups[0].auth, Some(auth.clone()));

    store
        .apply(&[Change::SetGroupVariables {
            id: group.id.clone(),
            variables: vec![EnvVariable::new("k".into(), "v".into())],
        }])
        .unwrap();
    let ws = store.load_workspace().unwrap();
    assert_eq!(
        ws.groups[0].auth,
        Some(auth),
        "auth survives a variable edit"
    );
    assert_eq!(ws.groups[0].variables[0].key, "k");

    store
        .apply(&[Change::SetGroupAuth {
            id: group.id.clone(),
            auth: None,
        }])
        .unwrap();
    let ws = store.load_workspace().unwrap();
    assert_eq!(ws.groups[0].auth, None);
    assert_eq!(
        ws.groups[0].variables[0].key, "k",
        "variables survive clearing auth"
    );
}

#[test]
fn folder_scripts_round_trip_and_survive_other_edits() {
    use rustman_core::domain::collection::CollectionAuth;
    use rustman_core::domain::model::Scripts;
    use rustman_core::domain::request::AuthType;

    let mut store = store();
    let sample = sample_collection();
    store.apply(&added(&sample)).unwrap();
    let ws = store.load_workspace().unwrap();
    let group = ws.groups[0].clone();

    let scripts = Scripts {
        pre_request: "set_header(\"X-Folder\", \"1\")".into(),
        post_response: "test(\"folder post\", true)".into(),
        test: "test(\"folder test\", true)".into(),
    };
    store
        .apply(&[Change::SetGroupScripts {
            id: group.id.clone(),
            scripts: scripts.clone(),
        }])
        .unwrap();
    let ws = store.load_workspace().unwrap();
    let stored = ws.groups.iter().find(|g| g.id == group.id).unwrap();
    assert_eq!(stored.scripts, scripts);

    store
        .apply(&[
            Change::SetGroupAuth {
                id: group.id.clone(),
                auth: Some(Box::new(CollectionAuth {
                    auth_type: AuthType::Bearer,
                    bearer_token: "token".into(),
                    ..CollectionAuth::default()
                })),
            },
            Change::SetGroupTags {
                id: group.id.clone(),
                tags: vec!["folder".into()],
            },
        ])
        .unwrap();
    let ws = store.load_workspace().unwrap();
    let stored = ws.groups.iter().find(|g| g.id == group.id).unwrap();
    assert_eq!(
        stored.scripts, scripts,
        "auth and tag edits keep the folder's scripts"
    );
    assert_eq!(stored.tags, ["folder"]);

    store
        .apply(&[Change::SetGroupScripts {
            id: group.id.clone(),
            scripts: Scripts::default(),
        }])
        .unwrap();
    let ws = store.load_workspace().unwrap();
    let stored = ws.groups.iter().find(|g| g.id == group.id).unwrap();
    assert_eq!(stored.scripts, Scripts::default());
    assert_eq!(stored.tags, ["folder"], "clearing scripts keeps tags");
}

#[test]
fn collection_folder_and_request_tags_round_trip_and_set_changes() {
    let mut store = store();
    let sample = sample_collection();
    store.apply(&added(&sample)).unwrap();
    let ws = store.load_workspace().unwrap();
    let group = ws.groups[0].clone();
    let mut request = ws.requests[0].clone();
    request.tags = vec!["request".into(), "shared".into()];

    store
        .apply(&[
            Change::SetCollectionTags {
                id: sample.collection.id.clone(),
                tags: vec!["collection".into(), "shared".into()],
            },
            Change::SetGroupTags {
                id: group.id.clone(),
                tags: vec!["folder".into()],
            },
            Change::PutRequest(Box::new(request.clone())),
        ])
        .unwrap();

    let ws = store.load_workspace().unwrap();
    assert_eq!(ws.collections[0].tags, ["collection", "shared"]);
    let stored_group = ws.groups.iter().find(|g| g.id == group.id).unwrap();
    assert_eq!(stored_group.tags, ["folder"]);
    assert_eq!(
        stored_group.variables, group.variables,
        "setting tags keeps folder variables"
    );
    assert_eq!(
        stored_group.auth, group.auth,
        "setting tags keeps folder auth"
    );
    let stored_request = ws.requests.iter().find(|r| r.id == request.id).unwrap();
    assert_eq!(stored_request.tags, ["request", "shared"]);

    store
        .apply(&[
            Change::SetCollectionTags {
                id: sample.collection.id.clone(),
                tags: Vec::new(),
            },
            Change::SetGroupTags {
                id: group.id.clone(),
                tags: Vec::new(),
            },
        ])
        .unwrap();
    let ws = store.load_workspace().unwrap();
    assert!(ws.collections[0].tags.is_empty());
    assert!(
        ws.groups
            .iter()
            .find(|g| g.id == group.id)
            .unwrap()
            .tags
            .is_empty()
    );
}
