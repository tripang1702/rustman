//! Scripts in the app: the shared engine host, and saving what scripts
//! change.

pub(crate) use rustman_script::Engine;

use std::collections::{BTreeMap, HashSet};

use rustman_core::domain::collection::{Collection, ScriptFlow};
use rustman_core::domain::model::{Request, Scripts};
use rustman_core::script::{FolderScripts, ScriptChain, ScriptsOutcome};
use rustman_core::store::Change;

use super::AppState;

/// Saves environment `env_id` once a script has changed it, as a manual edit
/// would.
pub(crate) fn save_env_changes(state: &AppState, env_id: Option<&str>, outcome: &ScriptsOutcome) {
    if outcome.env_changed
        && let Some(env) = state.environments.iter().find(|e| Some(e.id.as_str()) == env_id)
    {
        state.write(vec![Change::PutEnvironment(env.clone())]);
    }
}

/// Writes `writes` into `collection`'s variables, updating an enabled row or
/// appending a new enabled one. Returns whether anything changed.
pub(crate) fn apply_collection_vars(
    collection: &mut Collection,
    writes: &BTreeMap<String, String>,
) -> bool {
    let mut changed = false;
    for (name, value) in writes {
        if let Some(row) = collection
            .variables
            .iter_mut()
            .find(|v| v.enabled && v.key.trim() == name)
        {
            if row.value != *value {
                row.value = value.clone();
                changed = true;
            }
        } else {
            collection
                .variables
                .push(crate::domain::environment::EnvVariable::new(
                    name.clone(),
                    value.clone(),
                ));
            changed = true;
        }
    }
    changed
}

/// Persists collection-variable writes made by scripts on a single send.
pub(crate) fn save_collection_changes(
    state: &mut AppState,
    collection_id: &str,
    outcome: &ScriptsOutcome,
) {
    if outcome.collection_vars.is_empty() {
        return;
    }
    let mut changes = Vec::new();
    if let Some(collection) = state
        .collections
        .iter_mut()
        .find(|c| c.id == collection_id)
        && apply_collection_vars(collection, &outcome.collection_vars)
    {
        changes.push(Change::SetCollectionVariables {
            id: collection.id.clone(),
            variables: collection.variables.clone(),
        });
    }
    if !changes.is_empty() {
        state.write(changes);
    }
}

/// The collection and folder script text a request runs around it, cloned
/// out of app state so the request can be sent without holding borrows.
#[derive(Debug, Clone, Default)]
pub(crate) struct RequestScripts {
    pub flow: ScriptFlow,
    pub collection_pre_request: String,
    pub collection_post_response: String,
    pub collection_tests: String,
    /// Folders from outermost to innermost.
    pub folders: Vec<Scripts>,
}

impl RequestScripts {
    pub(crate) fn load(state: &AppState, request: &Request) -> Self {
        let mut out = Self::default();
        if let Some(collection) = state
            .collections
            .iter()
            .find(|c| c.id.as_str() == request.collection_id.as_str())
        {
            let settings = collection.settings_or_default();
            out.flow = settings.script_flow;
            out.collection_pre_request = settings.scripts.pre_request;
            out.collection_post_response = settings.scripts.post_response;
            out.collection_tests = settings.tests;
        }
        let mut chain: Vec<&crate::domain::group::Group> = Vec::new();
        let mut current = request
            .group_id
            .as_ref()
            .map(|id| id.as_str().to_owned());
        let mut seen = HashSet::new();
        while let Some(id) = current {
            if !seen.insert(id.clone()) {
                break;
            }
            let Some(group) = state.groups.iter().find(|g| g.id == id) else {
                break;
            };
            chain.push(group);
            current = (!group.parent_is_collection).then(|| group.parent_id.clone());
        }
        out.folders = chain
            .into_iter()
            .rev()
            .map(|group| group.scripts.clone())
            .collect();
        out
    }

    pub(crate) fn folder_scripts(&self) -> Vec<FolderScripts<'_>> {
        self.folders
            .iter()
            .map(|scripts| FolderScripts {
                pre_request: &scripts.pre_request,
                post_response: &scripts.post_response,
                tests: &scripts.test,
            })
            .collect()
    }

    pub(crate) fn chain<'a>(
        &'a self,
        folders: &'a [FolderScripts<'a>],
        iteration_data: &'a [(String, String)],
    ) -> ScriptChain<'a> {
        ScriptChain {
            flow: self.flow,
            collection_pre_request: &self.collection_pre_request,
            collection_post_response: &self.collection_post_response,
            collection_tests: &self.collection_tests,
            folders,
            iteration_data,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use rustman_core::domain::collection::{
        Collection, CollectionScripts, CollectionSettings, SavedRequest, ScriptFlow,
    };
    use rustman_core::domain::environment::EnvVariable;
    use rustman_core::domain::group::Group;
    use rustman_core::domain::model::{Request, Scripts};
    use rustman_core::script::ScriptInput;

    use super::{RequestScripts, apply_collection_vars};
    use crate::domain::environment::AppEnvironment;
    use crate::domain::request::KeyValue;
    use crate::domain::response::HttpResponse;
    use crate::state::tabs::RequestTabState;
    use crate::test_support::TempDir;

    fn pre_request_host_input(tab: &RequestTabState, env: Option<&AppEnvironment>) -> ScriptInput {
        ScriptInput::pre_request(&tab.to_request(), env)
    }

    fn test_host_input(tab: &RequestTabState, env: Option<&AppEnvironment>, resp: &HttpResponse) -> ScriptInput {
        ScriptInput::test(&tab.to_request(), env, resp)
    }

    fn env(vars: &[(&str, &str)]) -> AppEnvironment {
        AppEnvironment {
            id: "env-1".into(),
            name: "Test".into(),
            variables: vars
                .iter()
                .map(|(k, v)| crate::domain::environment::EnvVariable::new(k.to_string(), v.to_string()))
                .collect(),
            is_active: true,
            color: None,
            parent_id: None,
        }
    }

    fn kv(key: &str, value: &str, enabled: bool) -> KeyValue {
        KeyValue {
            id: uuid::Uuid::new_v4().to_string(),
            key: key.into(),
            value: value.into(),
            enabled,
        }
    }

    #[test]
    fn apply_collection_vars_updates_enabled_rows_and_appends_missing_ones() {
        let mut collection = Collection::new("Col".into());
        let mut disabled = EnvVariable::new("tenant".into(), "disabled".into());
        disabled.enabled = false;
        collection.variables = vec![
            EnvVariable::new("tenant".into(), "old".into()),
            disabled,
            EnvVariable::new("same".into(), "keep".into()),
        ];

        let writes = BTreeMap::from([
            ("tenant".to_owned(), "new".to_owned()),
            ("fresh".to_owned(), "1".to_owned()),
            ("same".to_owned(), "keep".to_owned()),
        ]);
        assert!(apply_collection_vars(&mut collection, &writes));
        assert_eq!(collection.variables[0].value, "new");
        assert!(!collection.variables[1].enabled);
        assert_eq!(collection.variables[2].value, "keep");
        let fresh = collection.variables.last().unwrap();
        assert_eq!((fresh.key.as_str(), fresh.value.as_str()), ("fresh", "1"));
        assert!(fresh.enabled);
        assert!(
            !apply_collection_vars(&mut collection, &writes),
            "writing the same values again reports no change"
        );
    }

    #[test]
    fn request_scripts_load_collection_flow_and_folders_outermost_first() {
        let dir = TempDir::new("request-scripts-load");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let mut collection = Collection::new("Col".into());
        collection.id = "col".into();
        collection.settings = Some(Box::new(CollectionSettings {
            scripts: CollectionScripts {
                pre_request: "collection pre".into(),
                ..CollectionScripts::default()
            },
            script_flow: ScriptFlow::Sequential,
            ..CollectionSettings::default()
        }));
        state.collections = vec![collection];

        let mut outer = Group::new("col".into(), true, "Outer".into(), 0);
        outer.id = "outer".into();
        outer.scripts = Scripts {
            pre_request: "outer pre".into(),
            ..Scripts::default()
        };
        let mut inner = Group::new("outer".into(), false, "Inner".into(), 0);
        inner.id = "inner".into();
        inner.scripts = Scripts {
            pre_request: "inner pre".into(),
            post_response: "inner post".into(),
            test: "inner test".into(),
        };
        state.groups = vec![inner, outer];

        let mut request: Request = SavedRequest::new_in("col".into(), "Req".into()).into();
        request.group_id = Some("inner".into());
        let scripts = RequestScripts::load(&state, &request);
        assert_eq!(scripts.flow, ScriptFlow::Sequential);
        assert_eq!(scripts.collection_pre_request, "collection pre");
        assert_eq!(
            scripts
                .folders
                .iter()
                .map(|s| s.pre_request.as_str())
                .collect::<Vec<_>>(),
            ["outer pre", "inner pre"]
        );
        let folders = scripts.folder_scripts();
        assert_eq!(folders.len(), 2);
        assert_eq!(folders[1].post_response, "inner post");
        assert_eq!(folders[1].tests, "inner test");

        let root: Request = SavedRequest::new_in("col".into(), "Root".into()).into();
        assert!(RequestScripts::load(&state, &root).folders.is_empty());
    }

    #[test]
    fn url_and_body_are_carried_in_both_pre_request_and_test_host_input() {
        let mut tab = RequestTabState::new();
        tab.url = "https://api.test/orders".to_owned();
        tab.body_type = crate::domain::request::BodyType::Json;
        tab.reset_body_editor(r#"{"qty": 1}"#);
        let resp = HttpResponse {
            status: 201,
            status_text: "Created".into(),
            headers: HashMap::new(),
            body: "{}".into(),
            body_size: 2,
            wire_size: None,
            body_stored: true,
            is_binary: false,
            binary_data: None,
            duration_ms: 5,
            error: None,
            redirects: Vec::new(),
        };

        let pre = pre_request_host_input(&tab, None);
        assert_eq!(pre.url, "https://api.test/orders");
        assert_eq!(pre.body, r#"{"qty": 1}"#);

        let test = test_host_input(&tab, None, &resp);
        assert_eq!(test.url, "https://api.test/orders");
        assert_eq!(test.body, r#"{"qty": 1}"#);
    }

    #[test]
    fn pre_request_input_finds_a_cookie_pasted_into_the_raw_cookie_string_field() {
        // Regression test: cookie() used to only see the structured Cookies
        // list, so pasting a real browser `Cookie:` header into the "Cookie
        // string" field under Auth (the natural thing to do with one) meant
        // any name in it was silently invisible to scripts.
        let mut tab = RequestTabState::new();
        tab.cookie_string =
            "sessionToken=16a2233f; accessToken=eyJhbGci.abc.def; planName=BFHL Health Prime"
                .to_owned();

        let input = pre_request_host_input(&tab, None);

        assert!(
            input
                .cookies
                .contains(&("accessToken".to_string(), "eyJhbGci.abc.def".to_string()))
        );
        assert!(
            input
                .cookies
                .contains(&("sessionToken".to_string(), "16a2233f".to_string()))
        );
    }

    #[test]
    fn structured_cookies_list_still_works_alongside_the_raw_cookie_string() {
        let mut tab = RequestTabState::new();
        tab.cookies = vec![kv("session_id", "abc", true)];
        tab.cookie_string = "accessToken=xyz".to_owned();

        let input = pre_request_host_input(&tab, None);

        assert!(
            input
                .cookies
                .contains(&("session_id".to_string(), "abc".to_string()))
        );
        assert!(
            input
                .cookies
                .contains(&("accessToken".to_string(), "xyz".to_string()))
        );
    }

    #[test]
    fn pre_request_input_only_includes_enabled_headers_and_cookies() {
        let mut tab = RequestTabState::new();
        tab.headers = vec![kv("Accept", "json", true), kv("X-Disabled", "no", false)];
        tab.cookies = vec![kv("session", "abc", true)];
        let e = env(&[("base_url", "https://api.test")]);

        let input = pre_request_host_input(&tab, Some(&e));

        assert_eq!(
            input.env,
            vec![("base_url".to_string(), "https://api.test".to_string())]
        );
        assert_eq!(
            input.headers,
            vec![("Accept".to_string(), "json".to_string())]
        );
        assert_eq!(
            input.cookies,
            vec![("session".to_string(), "abc".to_string())]
        );
        assert!(input.response.is_none());
    }

    #[test]
    fn test_input_carries_the_request_body_distinct_from_the_response_body() {
        // body() in a test script means "what did I send" (for debugging),
        // which is different from response.text()/response.json() ("what
        // came back") — the two must not be conflated.
        let mut tab = RequestTabState::new();
        tab.body_type = crate::domain::request::BodyType::Json;
        tab.reset_body_editor(r#"{"amount": 42}"#);
        let resp = HttpResponse {
            status: 200,
            status_text: "OK".into(),
            headers: HashMap::new(),
            body: "response body".into(),
            body_size: 13,
            wire_size: None,
            body_stored: true,
            is_binary: false,
            binary_data: None,
            duration_ms: 5,
            error: None,
            redirects: Vec::new(),
        };

        let input = test_host_input(&tab, None, &resp);

        assert_eq!(input.body, r#"{"amount": 42}"#);
        assert_eq!(input.response.unwrap().body, "response body");
    }

    #[test]
    fn test_input_uses_response_headers_not_request_headers_and_carries_status_body() {
        let mut tab = RequestTabState::new();
        tab.headers = vec![kv("X-Request-Only", "req", true)];
        let mut resp_headers = HashMap::new();
        resp_headers.insert("Content-Type".to_string(), "application/json".to_string());
        let resp = HttpResponse {
            status: 200,
            status_text: "OK".into(),
            headers: resp_headers,
            body: "{\"ok\":true}".into(),
            body_size: 11,
            wire_size: None,
            body_stored: true,
            is_binary: false,
            binary_data: None,
            duration_ms: 5,
            error: None,
            redirects: Vec::new(),
        };

        let input = test_host_input(&tab, None, &resp);

        assert_eq!(
            input.headers,
            vec![("Content-Type".to_string(), "application/json".to_string())]
        );
        let response = input.response.expect("response input should be set");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, "{\"ok\":true}");
    }
}
