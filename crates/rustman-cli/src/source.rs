use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rustman_core::domain::environment::{AppEnvironment, EnvVariable};
use rustman_core::domain::group::ImportedCollection;
use rustman_core::domain::model::Scripts;
use rustman_core::domain::proxy::{ProxySettings, ResolvedProxy};
use rustman_core::store::{SessionStore, Workspace, WorkspaceStore};

use rustman_formats::import::{ImportOutcome, import_collection};
use rustman_store::SqliteStore;
use serde::Deserialize;

use crate::args::RunOptions;

/// The collections to run and the environment to run them with.
pub(crate) struct Loaded {
    pub(crate) collections: Vec<ImportedCollection>,
    /// The app's global scripts, for a collection saved in the app.
    pub(crate) global: Scripts,
    /// The `--env` environment, or an empty one, with the `--var`s set and
    /// a file's own variables, like a Postman collection's, under both. It
    /// lives for the whole run, so what one request's scripts set, the next
    /// one reads.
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
}

pub(crate) fn load(options: &RunOptions) -> Result<Loaded, String> {
    let file = Path::new(&options.source);
    let from_file = file.is_file();
    let data_dir = resolve_data_dir(options.data_dir.as_deref());
    let saved = if from_file && options.env.is_none() {
        None
    } else {
        Some(saved_data(&data_dir)?)
    };
    let workspace = saved.as_ref().map(|(ws, _)| ws);
    let (outcome, global) = match &saved {
        Some((ws, session)) if !from_file => (
            vec![saved_collection(ws, &options.source)?].into(),
            session.global.clone(),
        ),
        _ => (imported(file)?, Scripts::default()),
    };
    let global_proxy = if from_file {
        ResolvedProxy::System
    } else {
        saved
            .as_ref()
            .map_or(ResolvedProxy::System, |(_, session)| {
                session.proxy.resolve()
            })
    };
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
    let base = if from_file {
        file.parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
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

/// The session settings the CLI honours: the global scripts and global proxy.
#[derive(Default)]
struct SavedSettings {
    global: Scripts,
    proxy: ProxySettings,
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
    }
    if !data_dir.join("rustman.db").is_file() {
        return Err(format!(
            "no saved Rustman data in {}; pass --data-dir, or a collection file",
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
            },
            proxy: session.proxy_settings,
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

fn imported(file: &Path) -> Result<ImportOutcome, String> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let outcome = import_collection(&text)?;
    for warning in &outcome.warnings {
        eprintln!("rustman-cli: {}: {warning}", file.display());
    }
    Ok(outcome)
}
