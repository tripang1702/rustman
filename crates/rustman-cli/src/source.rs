use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rustman_core::domain::environment::{AppEnvironment, EnvVariable};
use rustman_core::domain::group::ImportedCollection;
use rustman_core::domain::model::Scripts;
use rustman_core::domain::proxy::{ProxySettings, ResolvedProxy};
use rustman_core::store::{SessionStore, Workspace, WorkspaceStore};
use rustman_formats::import::{ImportOutcome, import_bruno_dir, import_collection};
use rustman_store::SqliteStore;
use serde::Deserialize;

use crate::args::RunOptions;

/// The collections to run and the environment to run them with.
pub(crate) struct Loaded {
    pub(crate) collections: Vec<ImportedCollection>,
    /// The app's global scripts, for a collection saved in the app.
    pub(crate) global: Scripts,
    /// The `--env` environment, or an empty one, with the `--var`s set and
    /// a source's environments under it. It lives for the whole run, so what
    /// one request's scripts set, the next one reads.
    pub(crate) env: AppEnvironment,
    /// The `--var` pairs, as the highest-precedence runtime layer: they
    /// override what a script sets, the same as typing them in for every
    /// request.
    pub(crate) runtime: std::collections::BTreeMap<String, String>,
    /// Per-collection `.env` values loaded from their configured files.
    pub(crate) dotenv: BTreeMap<String, BTreeMap<String, String>>,
    /// The saved workspace's global variables, or none for a collection file.
    pub(crate) global_variables: std::collections::BTreeMap<String, String>,
    /// The saved workspace's environments, for `--env`'s parent chain.
    pub(crate) all_envs: Vec<AppEnvironment>,
    /// The app's global proxy for saved collections, or `System` for a
    /// standalone collection file.
    pub(crate) global_proxy: ResolvedProxy,
    /// The app's saved "ignore certificate errors" setting for saved
    /// collections; standalone files leave it off.
    pub(crate) global_accept_invalid_certs: bool,
}

pub(crate) fn load(options: &RunOptions) -> Result<Loaded, String> {
    let path = Path::new(&options.source);
    let from_path = path.is_file() || path.is_dir();
    let data_dir = resolve_data_dir(options.data_dir.as_deref());
    let saved = if from_path && options.env.is_none() {
        None
    } else {
        Some(saved_data(&data_dir)?)
    };
    let workspace = saved.as_ref().map(|(ws, _)| ws);
    let (outcome, global) = match &saved {
        Some((ws, session)) if !from_path => (
            vec![saved_collection(ws, &options.source)?].into(),
            session.global.clone(),
        ),
        _ => (imported(path)?, Scripts::default()),
    };
    let global_proxy = if from_path {
        ResolvedProxy::System
    } else {
        saved
            .as_ref()
            .map_or(ResolvedProxy::System, |(_, session)| {
                session.proxy.resolve()
            })
    };
    let global_accept_invalid_certs = !from_path
        && saved
            .as_ref()
            .is_some_and(|(_, session)| session.accept_invalid_certs);
    let mut env = match (&options.env, workspace) {
        (Some(name), Some(ws)) => saved_env(ws, name)?,
        _ => AppEnvironment {
            id: "rustman-cli".to_owned(),
            name: "rustman-cli".to_owned(),
            variables: Vec::new(),
            is_active: true,
            color: None,
            parent_id: None,
        },
    };
    for var in outcome.environments.into_iter().flat_map(|e| e.variables) {
        if env.get(var.key.trim()).is_none() {
            env.variables.push(EnvVariable::new(var.key, var.value));
        }
    }
    for (key, value) in &options.vars {
        env.set(key, value.clone());
    }
    let runtime: std::collections::BTreeMap<String, String> =
        options.vars.iter().cloned().collect();
    let base = if from_path {
        if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf()
        }
    } else {
        data_dir
    };
    let dotenv = outcome
        .collections
        .iter()
        .filter_map(|collection| {
            let setting = collection.collection.settings_or_default().env_file;
            let path = rustman_core::dotenv::resolve_path(&base, &setting)?;
            let vars = read_dotenv(&path);
            (!vars.is_empty()).then(|| (collection.collection.id.clone(), vars))
        })
        .collect();
    let global_variables = workspace
        .map(|ws| ws.global_variables.clone())
        .unwrap_or_default();
    let all_envs = workspace
        .map(|ws| ws.environments.clone())
        .unwrap_or_default();
    Ok(Loaded {
        collections: outcome.collections,
        global,
        env,
        runtime,
        dotenv,
        global_variables,
        all_envs,
        global_proxy,
        global_accept_invalid_certs,
    })
}

fn read_dotenv(path: &Path) -> BTreeMap<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => rustman_core::dotenv::parse(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(error) => {
            eprintln!("rustman-cli: cannot read {}: {error}", path.display());
            BTreeMap::new()
        }
    }
}

/// What `docs` needs from a source: its collections and the environments
/// whose variable names it lists. Values are never read by the generator.
pub(crate) struct DocsSource {
    pub(crate) collections: Vec<ImportedCollection>,
    pub(crate) environments: Vec<AppEnvironment>,
}

/// Loads the source for `docs`: a collection file, or a saved collection
/// from the app's data directory.
pub(crate) fn load_docs(source: &str, data_dir: Option<&Path>) -> Result<DocsSource, String> {
    let file = Path::new(source);
    if file.is_file() {
        let outcome = imported(file)?;
        return Ok(DocsSource {
            collections: outcome.collections,
            environments: outcome.environments,
        });
    }
    let (workspace, _) = saved_data(&resolve_data_dir(data_dir))?;
    let collection = saved_collection(&workspace, source)?;
    Ok(DocsSource {
        collections: vec![collection],
        environments: workspace.environments,
    })
}

fn resolve_data_dir(chosen: Option<&Path>) -> PathBuf {
    chosen.map_or_else(
        || {
            dirs::data_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("rustman")
        },
        Path::to_path_buf,
    )
}

/// The session settings the CLI honours: the global scripts, global proxy
/// and global TLS certificate policy.
#[derive(Default)]
struct SavedSettings {
    global: Scripts,
    proxy: ProxySettings,
    accept_invalid_certs: bool,
}

/// The app's saved workspace and session settings. A directory without the
/// app's database is an error rather than a new, empty one.
fn saved_data(data_dir: &Path) -> Result<(Workspace, SavedSettings), String> {
    #[derive(Deserialize)]
    struct Session {
        #[serde(default)]
        global_pre_request_script: String,
        #[serde(default)]
        global_test_script: String,
        #[serde(default)]
        proxy_settings: ProxySettings,
        #[serde(default)]
        tls_accept_invalid_certs: bool,
    }
    if !data_dir.join("rustman.db").is_file() {
        return Err(format!(
            "no saved Rustman data in {}; pass --data-dir, a collection file, or a Bruno directory",
            data_dir.display()
        ));
    }
    let store = SqliteStore::open(data_dir).map_err(|e| e.to_string())?;
    let workspace = store.load_workspace().map_err(|e| e.to_string())?;
    let settings = match store.load_session::<Session>() {
        Ok(Some(session)) => SavedSettings {
            global: Scripts {
                pre_request: session.global_pre_request_script,
                test: session.global_test_script,
                ..Scripts::default()
            },
            proxy: session.proxy_settings,
            accept_invalid_certs: session.tls_accept_invalid_certs,
        },
        Ok(None) => SavedSettings::default(),
        Err(e) => {
            eprintln!("rustman-cli: running without the app's saved session settings: {e}");
            SavedSettings::default()
        }
    };
    Ok((workspace, settings))
}

fn saved_collection(ws: &Workspace, name: &str) -> Result<ImportedCollection, String> {
    let collection = unique(&ws.collections, name, |c| (&c.id, &c.name), "collection")?;
    let requests: Vec<_> = ws
        .requests
        .iter()
        .filter(|r| r.collection_id == collection.id)
        .cloned()
        .collect();
    Ok(ImportedCollection::from_parts(
        collection.clone(),
        &ws.groups,
        &requests,
    ))
}

fn saved_env(ws: &Workspace, name: &str) -> Result<AppEnvironment, String> {
    unique(&ws.environments, name, |e| (&e.id, &e.name), "environment").cloned()
}

/// The one item whose id or name is `wanted`.
fn unique<'a, T>(
    items: &'a [T],
    wanted: &str,
    id_and_name: impl Fn(&T) -> (&String, &String),
    what: &str,
) -> Result<&'a T, String> {
    let mut matches = items.iter().filter(|item| {
        let (id, name) = id_and_name(item);
        id == wanted || name == wanted
    });
    match (matches.next(), matches.next()) {
        (Some(item), None) => Ok(item),
        (None, _) => Err(format!("no saved {what} is called '{wanted}'")),
        (Some(_), Some(_)) => Err(format!(
            "more than one saved {what} is called '{wanted}'; use its id"
        )),
    }
}

fn imported(path: &Path) -> Result<ImportOutcome, String> {
    let outcome = if path.is_dir() {
        import_bruno_dir(path)?
    } else {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        import_collection(&text)?
    };
    for warning in &outcome.warnings {
        eprintln!("rustman-cli: {}: {warning}", path.display());
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rustman_testkit::TempDir;

    use super::*;

    fn options_for(source: &Path) -> RunOptions {
        RunOptions {
            source: source.to_string_lossy().into_owned(),
            request: None,
            env: None,
            vars: Vec::new(),
            timeout: Duration::from_secs(30),
            insecure: false,
            scripts: true,
            json: false,
            data_dir: None,
            csv_file_path: None,
            json_file_path: None,
            iteration_count: None,
            parallel: false,
            concurrency: None,
            tags: Vec::new(),
            exclude_tags: Vec::new(),
            reporter_json: None,
            reporter_junit: None,
            reporter_html: None,
        }
    }

    #[test]
    fn load_reads_saved_global_collection_and_request_tls_settings() {
        use rustman_core::domain::collection::{Collection, CollectionSettings, SavedRequest};
        use rustman_core::store::Change;
        use rustman_formats::import::{ExportOptions, native_export};

        let dir = TempDir::new("cli-source-tls");
        let mut collection = Collection::new("Shop".into());
        collection.settings = Some(Box::new(CollectionSettings {
            accept_invalid_certs: Some(true),
            ..CollectionSettings::default()
        }));
        let mut request = SavedRequest::new_in(collection.id.clone(), "One".into());
        request.url = "https://example.test/one".into();
        request.accept_invalid_certs = Some(false);
        let mut store = SqliteStore::open(dir.path()).unwrap();
        store
            .apply(&[
                Change::PutCollection(collection),
                Change::PutRequest(Box::new(request)),
            ])
            .unwrap();
        store
            .save_session(&serde_json::json!({ "tls_accept_invalid_certs": true }))
            .unwrap();
        drop(store);

        let mut options = options_for(dir.path());
        options.source = "Shop".into();
        options.data_dir = Some(dir.path().to_path_buf());
        let loaded = load(&options).unwrap();
        assert!(loaded.global_accept_invalid_certs);
        let saved = &loaded.collections[0];
        assert_eq!(
            saved.collection.settings_or_default().accept_invalid_certs,
            Some(true)
        );
        assert_eq!(saved.all_requests()[0].accept_invalid_certs, Some(false));

        let file = dir.path().join("standalone.json");
        let exported = ImportedCollection {
            collection: saved.collection.clone(),
            requests: saved
                .all_requests()
                .iter()
                .map(|request| (*request).clone())
                .collect(),
            groups: Vec::new(),
        };
        std::fs::write(&file, native_export(&exported, ExportOptions::default())).unwrap();
        let mut file_options = options_for(&file);
        file_options.data_dir = Some(dir.path().to_path_buf());
        let from_file = load(&file_options).unwrap();
        assert!(
            !from_file.global_accept_invalid_certs,
            "standalone files ignore the app session's global TLS setting"
        );
        assert_eq!(
            from_file.collections[0]
                .collection
                .settings_or_default()
                .accept_invalid_certs,
            Some(true)
        );
        assert_eq!(
            from_file.collections[0].all_requests()[0].accept_invalid_certs,
            Some(false)
        );
    }

    #[test]
    fn load_classic_bruno_directory() {
        let dir = TempDir::new("cli-source-bruno-classic");
        std::fs::write(
            dir.path().join("bruno.json"),
            r#"{"version":"1","name":"Demo Bruno","type":"collection"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("collection.bru"),
            "vars:pre-request {\n  base: https://example.test\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("ping.bru"),
            "meta {\n  name: Ping\n  type: http\n  seq: 1\n}\n\nget {\n  url: {{base}}/ping\n}\n",
        )
        .unwrap();

        let loaded = load(&options_for(dir.path())).unwrap();
        assert_eq!(loaded.collections.len(), 1);
        assert_eq!(loaded.collections[0].collection.name, "Demo Bruno");
        let requests = loaded.collections[0].all_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].name, "Ping");
        assert_eq!(requests[0].url, "{{base}}/ping");
        let vars = &loaded.collections[0].collection.variables;
        assert_eq!(vars.len(), 1);
        assert_eq!(
            (vars[0].key.as_str(), vars[0].value.as_str()),
            ("base", "https://example.test")
        );
        assert!(
            loaded.env.variables.is_empty(),
            "collection variables stay on the collection"
        );
    }

    #[test]
    fn load_opencollection_bruno_directory() {
        let dir = TempDir::new("cli-source-bruno-oc");
        std::fs::write(
            dir.path().join("opencollection.yml"),
            "opencollection: 1.0.0\ninfo:\n  name: OpenCollection Demo\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("health.yml"),
            "info:\n  name: Health\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: https://example.test/health\n",
        )
        .unwrap();

        let loaded = load(&options_for(dir.path())).unwrap();
        assert_eq!(loaded.collections.len(), 1);
        assert_eq!(loaded.collections[0].collection.name, "OpenCollection Demo");
        let requests = loaded.collections[0].all_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].name, "Health");
        assert_eq!(requests[0].url, "https://example.test/health");
    }

    #[test]
    fn load_empty_or_non_bruno_directory_returns_clear_error() {
        let empty = TempDir::new("cli-source-empty-dir");
        let err = load(&options_for(empty.path()))
            .err()
            .expect("empty dir should fail");
        assert!(
            err.contains("Bruno"),
            "expected error mentioning Bruno, got: {err}"
        );

        let non_bruno = TempDir::new("cli-source-non-bruno-dir");
        std::fs::write(non_bruno.path().join("notes.json"), r#"{"hello":"world"}"#).unwrap();
        let err = load(&options_for(non_bruno.path()))
            .err()
            .expect("non-Bruno dir should fail");
        assert!(
            err.contains("Not a Bruno project"),
            "expected clear non-Bruno error, got: {err}"
        );
    }
}
