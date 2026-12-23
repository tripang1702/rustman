//! `OpenCollection` YAML (Bruno's current collection format): a bundled
//! collection file, a single request or folder file, and environments.
//!
//! The reader accepts both the published flat auth shape
//! (`auth: {type: bearer, token: …}`) and the older externally tagged shape
//! (`auth: {bearer: {token: …}}`), and ignores fields it has no place for.

use serde_json::{Map, Value};

use rustman_core::domain::{
    collection::{
        Collection, CollectionAuth, CollectionScripts, CollectionSettings, HttpVersionMode,
        SavedRequest, ScriptFlow,
    },
    environment::{AppEnvironment, EnvVariable, VariableKind},
    group::{ImportedCollection, ImportedGroup},
    model::Scripts,
    request::{
        ApiKeyLocation, AuthType, BodyType, FormField, FormFieldType, HttpMethod, KeyValue,
        OAuth2Grant, TokenPlacement, reconcile_url_params,
    },
};

use super::common::{
    env_var, form_text, key_value, typed_value_kind, typed_value_text, value_text,
};
use super::{ImportOutcome, yaml};

/// Folders nested deeper than this are flattened by not being descended
/// into, so a hostile file can't exhaust the stack.
const MAX_FOLDER_DEPTH: usize = 64;

/// An `OpenCollection` document as collections (usually one), environments
/// and warnings.
#[allow(clippy::too_many_lines)]
pub fn import(input: &str) -> Result<ImportOutcome, String> {
    let value = parse(input)?;
    let root = value
        .as_object()
        .ok_or("not an OpenCollection file (expected a mapping)")?;
    let mut outcome = ImportOutcome::default();
    let mut warnings = Vec::new();

    // A standalone environment file: `name` + `variables`.
    if !root.contains_key("info")
        && !root.contains_key("items")
        && !root.contains_key("request")
        && !root.contains_key("opencollection")
        && root.get("variables").is_some_and(Value::is_array)
        && root.get("name").and_then(Value::as_str).is_some()
    {
        if let Some(env) = environment_from_value(&Value::Object(root.clone())) {
            outcome.environments.push(env);
        }
        return Ok(outcome);
    }

    let info = root.get("info").and_then(Value::as_object);
    let info_type = info
        .and_then(|i| i.get("type"))
        .and_then(Value::as_str)
        .unwrap_or_default();

    // A single request file: `info` + `http` (or `graphql`), no collection
    // wrapper.
    if root.get("http").is_some()
        || root.get("graphql").is_some()
        || info_type == "http"
        || info_type == "graphql"
    {
        let name = info
            .and_then(|i| i.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("Imported OpenCollection Request")
            .to_owned();
        let mut collection = Collection::new(name);
        collection.description = description_text(root.get("description"));
        let item = Value::Object(root.clone());
        let kind = if root.get("graphql").is_some() || info_type == "graphql" {
            "graphql"
        } else {
            "http"
        };
        let mut requests = Vec::new();
        if let Some(req) =
            request_from_item(&collection.id, None, &item, kind, 0, false, &mut warnings)
        {
            requests.push(req);
        }
        outcome.collections.push(ImportedCollection {
            collection,
            requests,
            groups: Vec::new(),
        });
        outcome.warnings = warnings;
        return Ok(outcome);
    }

    let collection_name = info
        .and_then(|i| i.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Imported OpenCollection")
        .to_owned();
    let mut collection = Collection::new(collection_name.clone());
    collection.description = description_text(root.get("description"));
    if let Some(tags) = info.and_then(|i| i.get("tags")).and_then(Value::as_array) {
        collection.tags = string_list(tags);
    }
    let mut script_flow = ScriptFlow::default();
    if let Some(extensions) = root.get("extensions").and_then(Value::as_object) {
        if let Some(tags) = extensions.get("x-rustman-tags").and_then(Value::as_array) {
            collection.tags = string_list(tags);
        }
        if let Some(flow) = extensions
            .get("bruno")
            .and_then(Value::as_object)
            .and_then(|bruno| bruno.get("scripts"))
            .and_then(Value::as_object)
            .and_then(|scripts| scripts.get("flow"))
            .and_then(Value::as_str)
            .and_then(|flow| flow.parse::<ScriptFlow>().ok())
        {
            script_flow = flow;
        }
    }

    if let Some(config) = root.get("config").and_then(Value::as_object) {
        parse_environments(
            config.get("environments"),
            &mut outcome.environments,
            &mut warnings,
        );
    }

    let mut settings = CollectionSettings::default();
    let mut inherited_auth = false;
    if let Some(defaults) = root.get("request").and_then(Value::as_object) {
        apply_request_defaults(
            defaults,
            &collection_name,
            &mut collection,
            &mut settings,
            &mut inherited_auth,
            &mut warnings,
        );
    }
    settings.script_flow = script_flow;
    if !settings.is_empty() {
        collection.settings = Some(Box::new(settings));
    }

    let items = root.get("items").and_then(Value::as_array);
    let (requests, groups) = match items {
        Some(items) => parse_items(
            &collection.id,
            None,
            items,
            inherited_auth,
            0,
            &mut warnings,
        ),
        None => (Vec::new(), Vec::new()),
    };

    outcome.collections.push(ImportedCollection {
        collection,
        requests,
        groups,
    });
    outcome.warnings = warnings;
    Ok(outcome)
}

fn parse(input: &str) -> Result<Value, String> {
    match serde_json::from_str(input) {
        Ok(value) => Ok(value),
        Err(e) if input.trim_start().starts_with(['{', '[']) => Err(format!("Not valid JSON: {e}")),
        Err(_) => yaml::to_json(input).map_err(|e| format!("Not valid YAML: {e}")),
    }
}

fn string_list(values: &[Value]) -> Vec<String> {
    values
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect()
}

fn parse_environments(
    value: Option<&Value>,
    out: &mut Vec<AppEnvironment>,
    warnings: &mut Vec<String>,
) {
    let Some(list) = value.and_then(Value::as_array) else {
        return;
    };
    let mut pending: Vec<(usize, String)> = Vec::new();
    for entry in list {
        let Some(env) = environment_from_value(entry) else {
            continue;
        };
        let extends = entry
            .get("extends")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        if let Some(parent) = extends {
            pending.push((out.len(), parent));
        }
        out.push(env);
    }
    for (index, parent_name) in pending {
        if let Some(parent) = out.iter().find(|e| e.name == parent_name) {
            let parent_id = parent.id.clone();
            if let Some(env) = out.get_mut(index) {
                env.parent_id = Some(parent_id);
            }
        } else {
            if let Some(env) = out.get(index) {
                warnings.push(format!(
                    "environment \"{}\" extends unknown environment \"{parent_name}\"",
                    env.name
                ));
            }
        }
    }
}

fn environment_from_value(value: &Value) -> Option<AppEnvironment> {
    let obj = value.as_object()?;
    let name = obj.get("name").and_then(value_text)?;
    if name.trim().is_empty() {
        return None;
    }
    let mut env = AppEnvironment::new(uuid::Uuid::new_v4().to_string(), name);
    env.color = obj
        .get("color")
        .and_then(Value::as_str)
        .filter(|color| !color.is_empty())
        .map(str::to_owned);
    env.variables = parse_variables(obj.get("variables"));
    Some(env)
}

/// Variables in either collections' `{name, value, disabled}` or request
/// `runtime.variables` shape. The value can be a typed wrapper
/// `{type: number, data: 4}` or a list of variants, of which the selected one
/// is read.
fn parse_variables(value: Option<&Value>) -> Vec<EnvVariable> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|entry| {
            let obj = entry.as_object()?;
            let key = variable_key(obj)?;
            let (text, kind) = variable_value(obj.get("value"), obj.get("type"));
            let mut var = env_var(
                &key,
                &text,
                !disabled(obj),
                &description_text(obj.get("description")),
            );
            var.kind = kind;
            var.secret = obj.get("secret").and_then(Value::as_bool).unwrap_or(false);
            Some(var)
        })
        .collect()
}

fn variable_value(value: Option<&Value>, outer_type: Option<&Value>) -> (String, VariableKind) {
    let named_kind =
        |name: Option<&str>| match name.unwrap_or_default().to_ascii_lowercase().as_str() {
            "number" => VariableKind::Number,
            "boolean" => VariableKind::Boolean,
            "object" => VariableKind::Object,
            _ => VariableKind::String,
        };
    let mut value = value;
    if let Some(Value::Array(variants)) = value {
        let selected = variants
            .iter()
            .find(|v| v.get("selected").and_then(Value::as_bool) == Some(true))
            .or_else(|| variants.first());
        value = selected.map(|v| v.get("value").unwrap_or(v));
    }
    match value {
        Some(Value::Object(map)) if map.contains_key("data") => {
            let typed = Value::Object(map.clone());
            (
                typed_value_text(&typed).unwrap_or_default(),
                typed_value_kind(&typed),
            )
        }
        Some(value) => {
            let kind = outer_type
                .and_then(Value::as_str)
                .map_or_else(|| kind_of_value(value), |name| named_kind(Some(name)));
            (typed_value_text(value).unwrap_or_default(), kind)
        }
        None => (
            String::new(),
            named_kind(outer_type.and_then(Value::as_str)),
        ),
    }
}

fn kind_of_value(value: &Value) -> VariableKind {
    match value {
        Value::Number(_) => VariableKind::Number,
        Value::Bool(_) => VariableKind::Boolean,
        Value::Object(_) => VariableKind::Object,
        _ => VariableKind::String,
    }
}

fn variable_key(obj: &Map<String, Value>) -> Option<String> {
    obj.get("name")
        .or_else(|| obj.get("key"))
        .and_then(value_text)
        .filter(|key| !key.is_empty())
}

fn description_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(obj)) => obj
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

fn disabled(obj: &Map<String, Value>) -> bool {
    obj.get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

#[allow(clippy::too_many_lines)]
fn parse_items(
    collection_id: &str,
    group_id: Option<&str>,
    items: &[Value],
    inherited_auth: bool,
    depth: usize,
    warnings: &mut Vec<String>,
) -> (Vec<SavedRequest>, Vec<ImportedGroup>) {
    let mut requests = Vec::new();
    let mut groups = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let info = obj.get("info").and_then(Value::as_object);
        let item_type = info
            .and_then(|i| i.get("type"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let name = info
            .and_then(|i| i.get("name"))
            .and_then(value_text)
            .unwrap_or_else(|| "Untitled".to_owned());
        if item_type == "folder" || obj.get("items").is_some_and(Value::is_array) {
            if depth >= MAX_FOLDER_DEPTH {
                warnings.push(format!(
                    "folder \"{name}\" is nested more than {MAX_FOLDER_DEPTH} levels deep, so its contents were skipped"
                ));
                continue;
            }
            let id = uuid::Uuid::new_v4().to_string();
            let mut folder_auth = None;
            let mut variables = Vec::new();
            let mut scripts = Scripts::default();
            let mut child_inherits = inherited_auth;
            if let Some(defaults) = obj.get("request").and_then(Value::as_object) {
                if let Some(auth) = defaults.get("auth") {
                    match parse_auth(auth, &name, warnings) {
                        Some(AuthSpec::Inherit) => {}
                        Some(AuthSpec::None) | None => child_inherits = false,
                        Some(AuthSpec::Unsupported(kind)) => {
                            warnings.push(format!(
                                "\"{name}\" uses {kind} auth, which Rustman doesn't import yet, so it was imported without auth"
                            ));
                            child_inherits = false;
                        }
                        Some(spec) => {
                            let mut auth = CollectionAuth::default();
                            apply_collection_auth(&mut auth, &spec);
                            folder_auth = Some(auth);
                            child_inherits = true;
                        }
                    }
                }
                variables = parse_variables(defaults.get("variables"));
                let (pre, after, tests) = parse_scripts(defaults.get("scripts"));
                scripts = Scripts {
                    pre_request: pre,
                    post_response: after,
                    test: tests,
                };
            }
            let child_items = obj.get("items").and_then(Value::as_array);
            let (child_requests, child_groups) = match child_items {
                Some(child_items) => parse_items(
                    collection_id,
                    Some(&id),
                    child_items,
                    child_inherits,
                    depth + 1,
                    warnings,
                ),
                None => (Vec::new(), Vec::new()),
            };
            let sort_order =
                seq_of(obj).unwrap_or_else(|| i64::try_from(index).unwrap_or(i64::MAX));
            let tags = info
                .and_then(|i| i.get("tags"))
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |tags| string_list(tags));
            groups.push(ImportedGroup {
                id,
                parent_id: group_id.unwrap_or(collection_id).to_owned(),
                parent_is_collection: group_id.is_none(),
                description: description_text(obj.get("description")),
                name,
                sort_order,
                requests: child_requests,
                groups: child_groups,
                variables,
                auth: folder_auth,
                tags,
                scripts,
            });
        } else if matches!(item_type, "http" | "graphql" | "")
            && (obj.get("http").is_some() || obj.get("graphql").is_some())
        {
            let kind = if obj.get("graphql").is_some() || item_type == "graphql" {
                "graphql"
            } else {
                "http"
            };
            if let Some(req) = request_from_item(
                collection_id,
                group_id,
                item,
                kind,
                index,
                inherited_auth,
                warnings,
            ) {
                requests.push(req);
            }
        } else if !item_type.is_empty() {
            warnings.push(format!(
                "\"{name}\" is a {item_type} item, which Rustman doesn't import yet, so it was skipped"
            ));
        }
    }
    (requests, groups)
}

fn seq_of(obj: &Map<String, Value>) -> Option<i64> {
    let seq = obj.get("info")?.get("seq")?;
    if let Some(n) = seq.as_i64() {
        return Some(n);
    }
    let n = seq.as_u64()?;
    Some(i64::try_from(n).unwrap_or(i64::MAX))
}

#[allow(clippy::too_many_arguments)]
fn request_from_item(
    collection_id: &str,
    group_id: Option<&str>,
    item: &Value,
    kind: &str,
    index: usize,
    inherited_auth: bool,
    warnings: &mut Vec<String>,
) -> Option<SavedRequest> {
    let obj = item.as_object()?;
    let info = obj.get("info").and_then(Value::as_object);
    let name = info
        .and_then(|i| i.get("name"))
        .and_then(value_text)
        .map_or_else(|| "Untitled".to_owned(), |name| name.trim().to_owned());
    let sort_order = seq_of(obj).unwrap_or_else(|| i64::try_from(index).unwrap_or(i64::MAX));
    let mut req = SavedRequest::new_in_group(
        collection_id.to_owned(),
        group_id.map(str::to_owned),
        name.clone(),
        sort_order,
    );
    req.description = description_text(
        obj.get("description")
            .or_else(|| info.and_then(|i| i.get("description"))),
    );
    if let Some(tags) = info.and_then(|i| i.get("tags")).and_then(Value::as_array) {
        req.tags = string_list(tags);
    }

    let details = if kind == "graphql" {
        obj.get("graphql").and_then(Value::as_object)
    } else {
        obj.get("http").and_then(Value::as_object)
    };
    let Some(details) = details else {
        return Some(req);
    };
    let raw_method = details
        .get("method")
        .and_then(value_text)
        .unwrap_or_else(|| "GET".to_owned());
    req.method = raw_method.parse().unwrap_or_else(|_| {
        warnings.push(format!(
            "\"{name}\" uses method {raw_method}, which Rustman can't send, so it was imported as GET"
        ));
        HttpMethod::Get
    });

    let raw_url = details.get("url").and_then(value_text).unwrap_or_default();
    let (path_params, query_params) = params_of(details.get("params"));
    let url = replace_path_params(&raw_url, &path_params);
    let (url, params) = reconcile_url_params(&url, &query_params);
    req.url = url;
    req.params = params.into_iter().filter(|p| !p.is_blank()).collect();
    req.headers = headers_of(details.get("headers"));

    if kind == "graphql" {
        req.body_type = BodyType::GraphQL;
        if let Some(body) = active_body(details.get("body")) {
            if let Some(query) = body.get("query").and_then(value_text) {
                req.body = query;
            }
            if let Some(variables) = body.get("variables") {
                req.graphql_variables = match variables {
                    Value::String(text) => text.clone(),
                    other => {
                        serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string())
                    }
                };
            }
        }
    } else {
        apply_body(&mut req, details.get("body"));
    }

    if let Some(auth) = details.get("auth") {
        match parse_auth(auth, &name, warnings) {
            Some(AuthSpec::Inherit) => req.auth_type = AuthType::Inherit,
            Some(AuthSpec::None) | None => req.auth_type = AuthType::None,
            Some(AuthSpec::Unsupported(kind)) => {
                warnings.push(format!(
                    "\"{name}\" uses {kind} auth, which Rustman doesn't import yet, so it was imported without auth"
                ));
                req.auth_type = AuthType::None;
            }
            Some(spec) => apply_auth(&mut req, &spec),
        }
    } else if inherited_auth {
        req.auth_type = AuthType::Inherit;
    }

    if let Some(runtime) = obj.get("runtime").and_then(Value::as_object) {
        req.request_vars = parse_variables(runtime.get("variables"));
        let (pre, after, tests) = parse_scripts(runtime.get("scripts"));
        req.pre_request_script = pre;
        req.post_response_script = after;
        req.test_script = tests;
        if runtime
            .get("assertions")
            .and_then(Value::as_array)
            .is_some_and(|assertions| !assertions.is_empty())
        {
            warnings.push(format!(
                "\"{name}\" has response assertions, which Rustman doesn't import yet, so they were left out"
            ));
        }
    }
    if let Some(settings) = obj.get("settings").and_then(Value::as_object) {
        apply_request_settings(&mut req, settings);
    }
    Some(req)
}

fn apply_request_defaults(
    defaults: &Map<String, Value>,
    owner: &str,
    collection: &mut Collection,
    settings: &mut CollectionSettings,
    inherited_auth: &mut bool,
    warnings: &mut Vec<String>,
) {
    if let Some(headers) = defaults.get("headers") {
        settings.headers = headers_of(Some(headers));
    }
    *inherited_auth = false;
    if let Some(auth) = defaults.get("auth") {
        match parse_auth(auth, owner, warnings) {
            Some(AuthSpec::Inherit | AuthSpec::None) | None => {}
            Some(AuthSpec::Unsupported(kind)) => {
                warnings.push(format!(
                    "\"{owner}\" uses {kind} auth, which Rustman doesn't import yet, so it was imported without auth"
                ));
            }
            Some(spec) => {
                apply_collection_auth(&mut settings.auth, &spec);
                *inherited_auth = true;
            }
        }
    }
    collection.variables = parse_variables(defaults.get("variables"));
    let (pre, after, tests) = parse_scripts(defaults.get("scripts"));
    settings.scripts = CollectionScripts {
        pre_request: pre,
        post_response: after,
    };
    settings.tests = tests;

    if let Some(settings_obj) = defaults.get("settings").and_then(Value::as_object) {
        for (key, target) in [("http", true), ("graphql", false)] {
            let Some(http) = settings_obj.get(key).and_then(Value::as_object) else {
                continue;
            };
            let Some(version) = http.get("httpVersion").and_then(Value::as_str) else {
                continue;
            };
            let mode = match version.to_ascii_lowercase().as_str() {
                "auto" => HttpVersionMode::Auto,
                "1.1" | "http1" | "http/1.1" => HttpVersionMode::Http1,
                "2" | "http2" | "http/2" => HttpVersionMode::Http2,
                _ => HttpVersionMode::Inherit,
            };
            if target {
                settings.request_settings.http_version = mode;
            } else {
                settings.request_settings.graphql_version = mode;
            }
        }
    }
}

fn apply_request_settings(req: &mut SavedRequest, settings: &Map<String, Value>) {
    let settings = settings
        .get("http")
        .or_else(|| settings.get("graphql"))
        .and_then(Value::as_object)
        .unwrap_or(settings);
    if let Some(encode) = settings.get("encodeUrl") {
        req.encode_url = encode.as_bool();
    }
    if let Some(timeout) = settings.get("timeout").and_then(Value::as_u64)
        && timeout > 0
    {
        req.timeout_ms = Some(timeout);
    }
    if let Some(follow) = settings.get("followRedirects") {
        req.follow_redirects = follow.as_bool();
    }
    if let Some(max) = settings.get("maxRedirects").and_then(Value::as_u64) {
        req.max_redirects = usize::try_from(max).ok();
    }
}

fn parse_scripts(scripts: Option<&Value>) -> (String, String, String) {
    let Some(list) = scripts.and_then(Value::as_array) else {
        return (String::new(), String::new(), String::new());
    };
    let mut before = Vec::new();
    let mut after = Vec::new();
    let mut tests = Vec::new();
    for script in list {
        let Some(code) = script.get("code").and_then(Value::as_str) else {
            continue;
        };
        if code.is_empty() {
            continue;
        }
        match script
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "before-request" => before.push(code.to_owned()),
            "after-response" => after.push(code.to_owned()),
            "tests" => tests.push(code.to_owned()),
            _ => {}
        }
    }
    (
        join_scripts(before),
        join_scripts(after),
        join_scripts(tests),
    )
}

fn join_scripts(parts: impl IntoIterator<Item = String>) -> String {
    parts
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn headers_of(value: Option<&Value>) -> Vec<KeyValue> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|entry| {
            let obj = entry.as_object()?;
            let key = obj.get("name").or_else(|| obj.get("key"));
            let key = key.and_then(value_text)?;
            let value = obj.get("value").and_then(value_text).unwrap_or_default();
            Some(key_value(&key, &value, !disabled(obj)))
        })
        .collect()
}

fn params_of(value: Option<&Value>) -> (Vec<(String, String, bool)>, Vec<KeyValue>) {
    let mut path = Vec::new();
    let mut query = Vec::new();
    let Some(list) = value.and_then(Value::as_array) else {
        return (path, query);
    };
    for entry in list {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(name) = obj
            .get("name")
            .or_else(|| obj.get("key"))
            .and_then(value_text)
        else {
            continue;
        };
        let value = obj.get("value").and_then(value_text).unwrap_or_default();
        let enabled = !disabled(obj);
        let kind = obj.get("type").and_then(Value::as_str).unwrap_or("query");
        if kind.eq_ignore_ascii_case("path") {
            path.push((name, value, enabled));
        } else if kind.is_empty() || kind.eq_ignore_ascii_case("query") {
            query.push(key_value(&name, &value, enabled));
        }
    }
    (path, query)
}

fn replace_path_params(url: &str, params: &[(String, String, bool)]) -> String {
    if params.is_empty() {
        return url.to_owned();
    }
    let end = url.find(['?', '#']).unwrap_or(url.len());
    let (path, rest) = url.split_at(end);
    let mut segments: Vec<String> = path.split('/').map(str::to_owned).collect();
    for (key, value, enabled) in params {
        if key.is_empty() || !enabled {
            continue;
        }
        let replacement = if value.is_empty() {
            format!("{{{{{key}}}}}")
        } else {
            value.clone()
        };
        for segment in &mut segments {
            if let Some(name) = segment.strip_prefix(':') {
                if name == key {
                    segment.clone_from(&replacement);
                }
            } else if let Some(start) = segment.find('{')
                && let Some(len) = segment[start + 1..].find('}')
            {
                let inner = &segment[start + 1..start + 1 + len];
                if inner == key {
                    *segment = segment.replacen(&format!("{{{key}}}"), &replacement, 1);
                }
            }
        }
    }
    let mut out = segments.join("/");
    out.push_str(rest);
    out
}

fn active_body(value: Option<&Value>) -> Option<&Map<String, Value>> {
    let value = value?;
    if let Some(array) = value.as_array() {
        let selected = array
            .iter()
            .find(|v| v.get("selected").and_then(Value::as_bool) == Some(true))
            .or_else(|| array.first())?;
        let inner = selected.get("body").unwrap_or(selected);
        return inner.as_object();
    }
    value.as_object()
}

fn apply_body(req: &mut SavedRequest, value: Option<&Value>) {
    let Some(body) = active_body(value) else {
        return;
    };
    let kind = body
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("text")
        .to_ascii_lowercase();
    match kind.as_str() {
        "json" => {
            req.body_type = BodyType::Json;
            req.body = body_text(body.get("data"));
        }
        "xml" => {
            req.body_type = BodyType::Xml;
            req.body = body_text(body.get("data"));
        }
        "text" | "sparql" | "html" => {
            req.body_type = BodyType::Text;
            req.body = body_text(body.get("data"));
        }
        "graphql" => {
            req.body_type = BodyType::GraphQL;
            req.body = body
                .get("data")
                .or_else(|| body.get("query"))
                .and_then(value_text)
                .unwrap_or_default();
            req.graphql_variables = body
                .get("variables")
                .and_then(value_text)
                .unwrap_or_default();
        }
        "form-urlencoded" | "multipart-form" => {
            let multipart = kind == "multipart-form";
            let data = body
                .get("data")
                .or_else(|| body.get("params"))
                .and_then(Value::as_array);
            let fields: Vec<FormField> = data
                .into_iter()
                .flatten()
                .filter_map(|field| form_field(field, multipart))
                .collect();
            if !fields.is_empty() {
                req.body_type = if multipart {
                    BodyType::FormData
                } else {
                    BodyType::FormUrlEncoded
                };
                req.form_data_fields = fields;
            }
        }
        "file" => {
            let files = body.get("data").and_then(Value::as_array);
            let first = files.and_then(|f| {
                f.iter()
                    .find(|entry| entry.get("selected").and_then(Value::as_bool) == Some(true))
                    .or_else(|| f.first())
            });
            let mut field = form_text("file", "", true);
            field.field_type = FormFieldType::File;
            field.file_name = first
                .and_then(|f| f.get("filePath"))
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
                .map(str::to_owned);
            field.mime_type = first
                .and_then(|f| f.get("contentType"))
                .and_then(Value::as_str)
                .filter(|mime| !mime.is_empty())
                .map(str::to_owned);
            req.body_type = BodyType::FormData;
            req.form_data_fields = vec![field];
        }
        _ => {}
    }
}

fn body_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
    }
}

fn form_field(field: &Value, multipart: bool) -> Option<FormField> {
    let obj = field.as_object()?;
    let name = obj
        .get("name")
        .or_else(|| obj.get("key"))
        .and_then(value_text)?;
    let enabled = !disabled(obj);
    let is_file = multipart && obj.get("type").and_then(Value::as_str) == Some("file");
    if is_file {
        let path = match obj.get("value") {
            Some(Value::Array(paths)) => paths.iter().find_map(Value::as_str),
            Some(Value::String(path)) => Some(path.as_str()),
            _ => obj.get("filePath").and_then(Value::as_str),
        };
        let mut out = form_text(&name, "", enabled);
        out.field_type = FormFieldType::File;
        out.file_name = path.filter(|path| !path.is_empty()).map(str::to_owned);
        out.mime_type = obj
            .get("contentType")
            .and_then(Value::as_str)
            .filter(|mime| !mime.is_empty())
            .map(str::to_owned);
        Some(out)
    } else {
        let value = match obj.get("value") {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(value_text)
                .collect::<Vec<_>>()
                .join(", "),
            Some(other) => value_text(other).unwrap_or_default(),
            None => String::new(),
        };
        Some(form_text(&name, &value, enabled))
    }
}

// ── Auth ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum AuthSpec {
    Inherit,
    None,
    Basic {
        username: String,
        password: String,
    },
    Bearer {
        token: String,
    },
    ApiKey {
        key: String,
        value: String,
        location: ApiKeyLocation,
    },
    Wsse {
        username: String,
        password: String,
    },
    Digest {
        username: String,
        password: String,
    },
    Ntlm {
        username: String,
        password: String,
        domain: String,
    },
    AwsV4 {
        access_key_id: String,
        secret_access_key: String,
        session_token: String,
        service: String,
        region: String,
        profile_name: String,
    },
    OAuth2 {
        grant: OAuth2Grant,
        authorization_url: String,
        access_token_url: String,
        refresh_token_url: String,
        client_id: String,
        client_secret: String,
        scope: String,
        username: String,
        password: String,
        redirect_uri: String,
        token_id: String,
        placement: TokenPlacement,
        token_prefix: String,
        token_param: String,
        auto_fetch: bool,
        auto_refresh: bool,
        extra_params: Vec<KeyValue>,
    },
    Unsupported(String),
}

fn field_str(obj: &Map<String, Value>, names: &[&str]) -> String {
    names
        .iter()
        .find_map(|name| obj.get(*name))
        .and_then(value_text)
        .unwrap_or_default()
}

fn field_bool(obj: &Map<String, Value>, names: &[&str]) -> bool {
    names
        .iter()
        .find_map(|name| obj.get(*name))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

#[allow(clippy::too_many_lines)]
fn parse_auth(value: &Value, owner: &str, warnings: &mut Vec<String>) -> Option<AuthSpec> {
    let obj = match value {
        Value::String(text) => {
            let text = text.trim().to_ascii_lowercase();
            return Some(match text.as_str() {
                "inherit" => AuthSpec::Inherit,
                "none" | "" => AuthSpec::None,
                other => AuthSpec::Unsupported(other.to_owned()),
            });
        }
        Value::Object(obj) if !obj.is_empty() => obj,
        _ => return None,
    };
    let (kind, details): (String, Map<String, Value>) =
        if let Some(kind) = obj.get("type").and_then(Value::as_str) {
            let nested = obj
                .iter()
                .find(|(key, value)| value.is_object() && key.eq_ignore_ascii_case(kind))
                .and_then(|(_, value)| value.as_object())
                .cloned();
            (
                kind.to_ascii_lowercase(),
                nested.unwrap_or_else(|| obj.clone()),
            )
        } else {
            // Externally tagged: `{bearer: {token: …}}`, or a flat `{token: …}`
            // with no type at all.
            let tagged = obj.iter().find(|(key, value)| {
                value.is_object()
                    && matches!(
                        key.to_ascii_lowercase().as_str(),
                        "bearer"
                            | "basic"
                            | "apikey"
                            | "api_key"
                            | "wsse"
                            | "awsv4"
                            | "oauth2"
                            | "digest"
                            | "ntlm"
                            | "oauth1"
                            | "inherit"
                            | "none"
                    )
            });
            match tagged {
                Some((key, value)) => {
                    let kind = key.to_ascii_lowercase();
                    let details = value.as_object().cloned().unwrap_or_else(|| obj.clone());
                    (kind, details)
                }
                None => return Some(AuthSpec::None),
            }
        };
    let spec = match kind.as_str() {
        "inherit" => AuthSpec::Inherit,
        "none" => AuthSpec::None,
        "bearer" => AuthSpec::Bearer {
            token: field_str(&details, &["token"]),
        },
        "basic" => AuthSpec::Basic {
            username: field_str(&details, &["username", "user"]),
            password: field_str(&details, &["password", "pass"]),
        },
        "apikey" | "api_key" => AuthSpec::ApiKey {
            key: field_str(&details, &["key", "name"]),
            value: field_str(&details, &["value"]),
            location: if field_str(&details, &["placement", "in", "location"])
                .eq_ignore_ascii_case("query")
            {
                ApiKeyLocation::Query
            } else {
                ApiKeyLocation::Header
            },
        },
        "wsse" => AuthSpec::Wsse {
            username: field_str(&details, &["username"]),
            password: field_str(&details, &["password"]),
        },
        "digest" => AuthSpec::Digest {
            username: field_str(&details, &["username", "user"]),
            password: field_str(&details, &["password", "pass"]),
        },
        "ntlm" => AuthSpec::Ntlm {
            username: field_str(&details, &["username", "user"]),
            password: field_str(&details, &["password", "pass"]),
            domain: field_str(&details, &["domain"]),
        },
        "awsv4" | "aws_v4" => AuthSpec::AwsV4 {
            access_key_id: field_str(&details, &["accessKeyId", "access_key_id"]),
            secret_access_key: field_str(&details, &["secretAccessKey", "secret_access_key"]),
            session_token: field_str(&details, &["sessionToken", "session_token"]),
            service: field_str(&details, &["service"]),
            region: field_str(&details, &["region"]),
            profile_name: field_str(&details, &["profileName", "profile_name"]),
        },
        "oauth2" => parse_oauth2(&details, owner, warnings),
        other => AuthSpec::Unsupported(other.to_owned()),
    };
    Some(spec)
}

#[allow(clippy::too_many_lines)]
fn parse_oauth2(details: &Map<String, Value>, owner: &str, warnings: &mut Vec<String>) -> AuthSpec {
    let flow = field_str(details, &["flow", "grantType", "grant"]);
    let grant = match flow.to_ascii_lowercase().as_str() {
        "client_credentials" | "clientcredentials" | "application" => {
            OAuth2Grant::ClientCredentials
        }
        "resource_owner_password_credentials" | "password" | "resourceownerpassword" => {
            OAuth2Grant::Password
        }
        "authorization_code" | "authorizationcode" | "accesscode" => OAuth2Grant::AuthorizationCode,
        "implicit" => {
            warnings.push(format!(
                "\"{owner}\" uses the implicit OAuth 2.0 grant, imported as Authorization Code"
            ));
            OAuth2Grant::AuthorizationCode
        }
        "" => OAuth2Grant::ClientCredentials,
        other => {
            warnings.push(format!(
                "\"{owner}\" uses OAuth 2.0 grant \"{other}\", imported as Client Credentials"
            ));
            OAuth2Grant::ClientCredentials
        }
    };
    let credentials = details.get("credentials").and_then(Value::as_object);
    let owner = details.get("resourceOwner").and_then(Value::as_object);
    let scope = match details.get("scope") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(value_text)
            .collect::<Vec<_>>()
            .join(" "),
        Some(value) => value_text(value).unwrap_or_default(),
        None => String::new(),
    };
    let token_config = details.get("tokenConfig").and_then(Value::as_object);
    let mut placement = TokenPlacement::Header;
    let mut token_param = String::new();
    let mut token_id = String::new();
    if let Some(config) = token_config {
        token_id = field_str(config, &["id"]);
        match config.get("placement") {
            Some(Value::String(text)) => match text.to_ascii_lowercase().as_str() {
                "query" | "url" => placement = TokenPlacement::Url,
                _ => {}
            },
            Some(Value::Object(place)) => {
                if let Some(query) = place.get("query").and_then(Value::as_str) {
                    placement = TokenPlacement::Url;
                    query.clone_into(&mut token_param);
                }
            }
            _ => {}
        }
    }
    let settings = details.get("settings").and_then(Value::as_object);
    let mut extra_params = Vec::new();
    if let Some(params) = details
        .get("additionalParameters")
        .and_then(|p| p.get("accessTokenRequest"))
        .and_then(Value::as_array)
    {
        for param in params {
            let Some(name) = param.get("name").and_then(Value::as_str) else {
                continue;
            };
            let value = param.get("value").and_then(value_text).unwrap_or_default();
            extra_params.push(key_value(name, &value, true));
        }
    }
    AuthSpec::OAuth2 {
        grant,
        authorization_url: field_str(details, &["authorizationUrl", "authorization_url"]),
        access_token_url: field_str(
            details,
            &[
                "accessTokenUrl",
                "tokenUrl",
                "access_token_url",
                "token_url",
            ],
        ),
        refresh_token_url: field_str(details, &["refreshTokenUrl", "refresh_token_url"]),
        client_id: credentials.map_or_else(
            || field_str(details, &["clientId", "client_id"]),
            |c| field_str(c, &["clientId", "client_id"]),
        ),
        client_secret: credentials.map_or_else(
            || field_str(details, &["clientSecret", "client_secret"]),
            |c| field_str(c, &["clientSecret", "client_secret"]),
        ),
        scope,
        username: owner.map_or_else(
            || field_str(details, &["username"]),
            |c| field_str(c, &["username"]),
        ),
        password: owner.map_or_else(
            || field_str(details, &["password"]),
            |c| field_str(c, &["password"]),
        ),
        redirect_uri: field_str(details, &["callbackUrl", "redirectUri", "redirect_uri"]),
        token_id,
        placement,
        token_prefix: field_str(details, &["tokenPrefix", "token_prefix"]),
        token_param,
        auto_fetch: settings.is_some_and(|s| field_bool(s, &["autoFetchToken"])),
        auto_refresh: settings.is_some_and(|s| field_bool(s, &["autoRefreshToken"])),
        extra_params,
    }
}

fn apply_auth(req: &mut SavedRequest, spec: &AuthSpec) {
    match spec {
        AuthSpec::None => req.auth_type = AuthType::None,
        AuthSpec::Inherit => req.auth_type = AuthType::Inherit,
        AuthSpec::Basic { username, password } => {
            req.auth_type = AuthType::Basic;
            req.basic_user.clone_from(username);
            req.basic_pass.clone_from(password);
        }
        AuthSpec::Bearer { token } => {
            req.auth_type = AuthType::Bearer;
            req.bearer_token.clone_from(token);
        }
        AuthSpec::ApiKey {
            key,
            value,
            location,
        } => {
            req.auth_type = AuthType::ApiKey;
            req.api_key_name.clone_from(key);
            req.api_key_value.clone_from(value);
            req.api_key_location = *location;
        }
        AuthSpec::Wsse { username, password } => {
            req.auth_type = AuthType::Wsse;
            req.wsse_username.clone_from(username);
            req.wsse_password.clone_from(password);
        }
        AuthSpec::Digest { username, password } => {
            req.auth_type = AuthType::Digest;
            req.digest_username.clone_from(username);
            req.digest_password.clone_from(password);
        }
        AuthSpec::Ntlm {
            username,
            password,
            domain,
        } => {
            req.auth_type = AuthType::Ntlm;
            req.ntlm_username.clone_from(username);
            req.ntlm_password.clone_from(password);
            req.ntlm_domain.clone_from(domain);
        }
        AuthSpec::AwsV4 {
            access_key_id,
            secret_access_key,
            session_token,
            service,
            region,
            profile_name,
        } => {
            req.auth_type = AuthType::AwsV4;
            req.aws_access_key_id.clone_from(access_key_id);
            req.aws_secret_access_key.clone_from(secret_access_key);
            req.aws_session_token.clone_from(session_token);
            req.aws_service.clone_from(service);
            req.aws_region.clone_from(region);
            req.aws_profile_name.clone_from(profile_name);
        }
        AuthSpec::OAuth2 {
            grant,
            authorization_url,
            access_token_url,
            refresh_token_url,
            client_id,
            client_secret,
            scope,
            username,
            password,
            redirect_uri,
            token_id,
            placement,
            token_prefix,
            token_param,
            auto_fetch,
            auto_refresh,
            extra_params,
        } => {
            req.auth_type = AuthType::OAuth2;
            req.oauth2_grant = *grant;
            req.oauth2_authorization_url.clone_from(authorization_url);
            req.oauth2_access_token_url.clone_from(access_token_url);
            req.oauth2_refresh_token_url.clone_from(refresh_token_url);
            req.oauth2_client_id.clone_from(client_id);
            req.oauth2_client_secret.clone_from(client_secret);
            req.oauth2_scope.clone_from(scope);
            req.oauth2_username.clone_from(username);
            req.oauth2_password.clone_from(password);
            req.oauth2_redirect_uri.clone_from(redirect_uri);
            req.oauth2_token_id.clone_from(token_id);
            req.oauth2_token_placement = *placement;
            req.oauth2_token_prefix.clone_from(token_prefix);
            req.oauth2_token_param.clone_from(token_param);
            req.oauth2_auto_fetch = *auto_fetch;
            req.oauth2_auto_refresh = *auto_refresh;
            req.oauth2_extra_params.clone_from(extra_params);
        }
        AuthSpec::Unsupported(_) => req.auth_type = AuthType::None,
    }
}

fn apply_collection_auth(auth: &mut CollectionAuth, spec: &AuthSpec) {
    match spec {
        AuthSpec::Basic { username, password } => {
            auth.auth_type = AuthType::Basic;
            auth.basic_user.clone_from(username);
            auth.basic_pass.clone_from(password);
        }
        AuthSpec::Bearer { token } => {
            auth.auth_type = AuthType::Bearer;
            auth.bearer_token.clone_from(token);
        }
        AuthSpec::ApiKey {
            key,
            value,
            location,
        } => {
            auth.auth_type = AuthType::ApiKey;
            auth.api_key_name.clone_from(key);
            auth.api_key_value.clone_from(value);
            auth.api_key_location = *location;
        }
        AuthSpec::Wsse { username, password } => {
            auth.auth_type = AuthType::Wsse;
            auth.wsse_username.clone_from(username);
            auth.wsse_password.clone_from(password);
        }
        AuthSpec::Digest { username, password } => {
            auth.auth_type = AuthType::Digest;
            auth.digest_username.clone_from(username);
            auth.digest_password.clone_from(password);
        }
        AuthSpec::Ntlm {
            username,
            password,
            domain,
        } => {
            auth.auth_type = AuthType::Ntlm;
            auth.ntlm_username.clone_from(username);
            auth.ntlm_password.clone_from(password);
            auth.ntlm_domain.clone_from(domain);
        }
        AuthSpec::AwsV4 {
            access_key_id,
            secret_access_key,
            session_token,
            service,
            region,
            profile_name,
        } => {
            auth.auth_type = AuthType::AwsV4;
            auth.aws_access_key_id.clone_from(access_key_id);
            auth.aws_secret_access_key.clone_from(secret_access_key);
            auth.aws_session_token.clone_from(session_token);
            auth.aws_service.clone_from(service);
            auth.aws_region.clone_from(region);
            auth.aws_profile_name.clone_from(profile_name);
        }
        AuthSpec::OAuth2 {
            grant,
            authorization_url,
            access_token_url,
            refresh_token_url,
            client_id,
            client_secret,
            scope,
            username,
            password,
            redirect_uri,
            token_id,
            placement,
            token_prefix,
            token_param,
            auto_fetch,
            auto_refresh,
            extra_params,
        } => {
            auth.auth_type = AuthType::OAuth2;
            auth.oauth2_grant = *grant;
            auth.oauth2_authorization_url.clone_from(authorization_url);
            auth.oauth2_access_token_url.clone_from(access_token_url);
            auth.oauth2_refresh_token_url.clone_from(refresh_token_url);
            auth.oauth2_client_id.clone_from(client_id);
            auth.oauth2_client_secret.clone_from(client_secret);
            auth.oauth2_scope.clone_from(scope);
            auth.oauth2_username.clone_from(username);
            auth.oauth2_password.clone_from(password);
            auth.oauth2_redirect_uri.clone_from(redirect_uri);
            auth.oauth2_token_id.clone_from(token_id);
            auth.oauth2_token_placement = *placement;
            auth.oauth2_token_prefix.clone_from(token_prefix);
            auth.oauth2_token_param.clone_from(token_param);
            auth.oauth2_auto_fetch = *auto_fetch;
            auth.oauth2_auto_refresh = *auto_refresh;
            auth.oauth2_extra_params.clone_from(extra_params);
        }
        AuthSpec::None | AuthSpec::Inherit | AuthSpec::Unsupported(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> ImportOutcome {
        import(include_str!(
            "../../tests/fixtures/opencollection-storefront.yml"
        ))
        .unwrap()
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn fixture_imports_collection_defaults_environments_and_items() {
        let outcome = fixture();
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert_eq!(outcome.environments.len(), 2);
        let dev = &outcome.environments[0];
        assert_eq!(dev.name, "Development");
        assert_eq!(dev.color.as_deref(), Some("#7dd3fc"));
        let api_key = dev.variables.iter().find(|v| v.key == "apiKey").unwrap();
        assert_eq!((api_key.value.as_str(), api_key.secret), ("dev-key", true));
        let prod = &outcome.environments[1];
        assert_eq!(prod.name, "Production");
        assert_eq!(prod.parent_id.as_deref(), Some(dev.id.as_str()));

        let ic = &outcome.collections[0];
        let collection = &ic.collection;
        assert_eq!(collection.name, "OpenCollection Storefront");
        assert_eq!(collection.tags, Vec::<String>::new());
        let settings = collection.settings.as_deref().unwrap();
        assert_eq!(settings.headers[0].key, "Accept");
        assert_eq!(settings.auth.auth_type, AuthType::Bearer);
        assert_eq!(settings.auth.bearer_token, "{{token}}");
        assert_eq!(collection.variables[0].key, "page");
        assert_eq!(collection.variables[0].value, "1");
        assert_eq!(
            settings.scripts.pre_request,
            "console.log('collection before')"
        );
        assert_eq!(
            settings.scripts.post_response,
            "console.log('collection after')"
        );
        assert_eq!(settings.tests, "expect(res.status).to.equal(200)");
        assert_eq!(settings.script_flow, ScriptFlow::Sequential);

        assert_eq!(ic.requests.len(), 2);
        let health = ic.requests.iter().find(|r| r.name == "Health").unwrap();
        assert_eq!(
            health.auth_type,
            AuthType::None,
            "explicit none overrides collection auth"
        );
        let search = ic.requests.iter().find(|r| r.name == "Search").unwrap();
        assert_eq!(search.body_type, BodyType::GraphQL);
        assert_eq!(search.method, HttpMethod::Post);
        assert_eq!(
            search.auth_type,
            AuthType::Inherit,
            "absent auth inherits concrete collection auth"
        );
        assert!(search.body.starts_with("query Search"));
        assert_eq!(search.graphql_variables, r#"{"q": "keyboard"}"#);

        let [folder] = ic.groups.as_slice() else {
            panic!("expected one folder: {:?}", ic.groups);
        };
        assert_eq!(folder.name, "Products");
        assert_eq!(folder.tags, ["catalog"]);
        assert_eq!(folder.variables[0].key, "folderVar");
        let folder_auth = folder.auth.as_ref().unwrap();
        assert_eq!(folder_auth.auth_type, AuthType::Basic);
        assert_eq!(folder_auth.basic_user, "demo");
        assert_eq!(folder_auth.basic_pass, "demo-pass");
        assert_eq!(
            folder.scripts,
            Scripts {
                pre_request: "console.log('folder before')".into(),
                post_response: "console.log('folder after')".into(),
                test: "expect(res.status).to.equal(200)".into(),
            }
        );
        assert_eq!(folder.requests.len(), 3);

        let list = &folder.requests[0];
        assert_eq!(list.name, "List products");
        assert_eq!(list.tags, ["products", "read"]);
        assert_eq!(list.method, HttpMethod::Get);
        assert_eq!(list.url, "https://api.example.com/acme/products?page=2");
        assert_eq!(
            list.params
                .iter()
                .map(|p| (p.key.as_str(), p.value.as_str(), p.enabled))
                .collect::<Vec<_>>(),
            [("page", "2", true), ("sort", "name", false)]
        );
        assert_eq!(
            list.headers
                .iter()
                .map(|h| (h.key.as_str(), h.value.as_str(), h.enabled))
                .collect::<Vec<_>>(),
            [("X-Request-Id", "abc", true), ("X-Disabled", "nope", false),]
        );
        assert_eq!(list.auth_type, AuthType::ApiKey);
        assert_eq!(list.api_key_name, "X-Api-Key");
        assert_eq!(list.api_key_value, "{{apiKey}}");
        assert_eq!(list.api_key_location, ApiKeyLocation::Header);
        assert_eq!(list.request_vars[0].key, "localVar");
        assert_eq!(list.request_vars[0].value, "42");
        assert_eq!(list.request_vars[0].kind, VariableKind::Number);
        assert_eq!(list.pre_request_script, "console.log('request before')");
        assert_eq!(list.post_response_script, "console.log('request after')");
        assert_eq!(list.test_script, "expect(res.body).to.be.an('array')");
        assert_eq!(list.encode_url, Some(true));
        assert_eq!(list.timeout_ms, Some(5000));
        assert_eq!(list.follow_redirects, Some(false));
        assert_eq!(list.max_redirects, Some(3));

        let create = &folder.requests[1];
        assert_eq!(create.auth_type, AuthType::Inherit);
        assert_eq!(create.body_type, BodyType::Json);
        assert!(create.body.contains("Keyboard"));

        let upload = &folder.requests[2];
        assert_eq!(upload.body_type, BodyType::FormData);
        assert_eq!(upload.form_data_fields.len(), 2);
        assert_eq!(upload.form_data_fields[0].key, "caption");
        assert_eq!(upload.form_data_fields[1].field_type, FormFieldType::File);
        assert_eq!(
            upload.form_data_fields[1].file_name.as_deref(),
            Some("front.png")
        );
        assert_eq!(
            upload.form_data_fields[1].mime_type.as_deref(),
            Some("image/png")
        );
        assert_eq!(upload.auth_type, AuthType::OAuth2);
        assert_eq!(upload.oauth2_grant, OAuth2Grant::ClientCredentials);
        assert_eq!(
            upload.oauth2_access_token_url,
            "https://auth.example.com/token"
        );
        assert_eq!(
            upload.oauth2_refresh_token_url,
            "https://auth.example.com/refresh"
        );
        assert_eq!(upload.oauth2_client_id, "storefront");
        assert_eq!(upload.oauth2_client_secret, "super-secret");
        assert_eq!(upload.oauth2_scope, "catalog.write catalog.read");
        assert_eq!(upload.oauth2_token_placement, TokenPlacement::Url);
        assert_eq!(upload.oauth2_token_param, "access_token");
        assert!(upload.oauth2_auto_fetch);
    }

    #[test]
    fn a_single_request_file_imports_as_a_one_request_collection() {
        let outcome = import(
            "info:\n  name: Ping\n  type: http\nhttp:\n  method: GET\n  url: https://x.io/ping\n",
        )
        .unwrap();
        let ic = &outcome.collections[0];
        assert_eq!(ic.collection.name, "Ping");
        assert_eq!(ic.requests.len(), 1);
        assert_eq!(ic.requests[0].name, "Ping");
        assert_eq!(ic.requests[0].method, HttpMethod::Get);
        assert_eq!(ic.requests[0].url, "https://x.io/ping");
    }

    #[test]
    fn a_standalone_environment_file_imports() {
        let outcome = import(
            "name: Staging\nvariables:\n  - name: base\n    value: https://staging.example\n",
        )
        .unwrap();
        assert!(outcome.collections.is_empty());
        let [env] = outcome.environments.as_slice() else {
            panic!("expected one environment");
        };
        assert_eq!(env.name, "Staging");
        assert_eq!(env.get("base"), Some("https://staging.example"));
    }

    #[test]
    fn folder_auth_none_overrides_collection_auth_for_its_requests() {
        let outcome = import(
            r#"{
              "opencollection": "1.0.0",
              "info": {"name": "C"},
              "request": {"auth": {"type": "bearer", "token": "t"}},
              "items": [
                {"info": {"name": "Open", "type": "folder"},
                 "request": {"auth": "none"},
                 "items": [{"info": {"name": "Inner", "type": "http"},
                            "http": {"method": "GET", "url": "https://x.io"}}]},
                {"info": {"name": "Inherits", "type": "http"},
                 "http": {"method": "GET", "url": "https://x.io"}},
                {"info": {"name": "Own", "type": "http"},
                 "http": {"method": "GET", "url": "https://x.io", "auth": {"type": "bearer", "token": "u"}}}
              ]
            }"#,
        )
        .unwrap();
        let ic = &outcome.collections[0];
        let open = &ic.groups[0].requests[0];
        assert_eq!(open.auth_type, AuthType::None);
        assert_eq!(ic.requests[0].auth_type, AuthType::Inherit);
        assert_eq!(ic.requests[1].auth_type, AuthType::Bearer);
        assert_eq!(ic.requests[1].bearer_token, "u");
    }

    #[test]
    fn unsupported_auth_and_implicit_oauth_are_reported() {
        let outcome = import(
            r#"{
              "opencollection": "1.0.0",
              "info": {"name": "C"},
              "items": [
                {"info": {"name": "Digest request", "type": "http"},
                 "http": {"method": "GET", "url": "https://x.io",
                          "auth": {"type": "digest", "username": "u", "password": "p"}}},
                {"info": {"name": "Implicit request", "type": "http"},
                 "http": {"method": "GET", "url": "https://x.io",
                          "auth": {"type": "oauth2", "flow": "implicit",
                                   "authorizationUrl": "https://auth.example/authorize"}}},
                {"info": {"name": "Stream", "type": "websocket"},
                 "websocket": {"url": "wss://x.io/ws"}}
              ]
            }"#,
        )
        .unwrap();
        let ic = &outcome.collections[0];
        assert_eq!(ic.requests.len(), 2);
        assert_eq!(ic.requests[0].auth_type, AuthType::Digest);
        assert_eq!(ic.requests[0].digest_username, "u");
        assert_eq!(ic.requests[0].digest_password, "p");
        assert_eq!(ic.requests[1].auth_type, AuthType::OAuth2);
        assert_eq!(ic.requests[1].oauth2_grant, OAuth2Grant::AuthorizationCode);
        assert_eq!(
            ic.requests[1].oauth2_authorization_url,
            "https://auth.example/authorize"
        );
        assert!(
            !outcome.warnings.iter().any(|w| w.contains("digest auth")),
            "{:?}",
            outcome.warnings
        );
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.contains("implicit OAuth 2.0 grant")),
            "{:?}",
            outcome.warnings
        );
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.contains("websocket item")),
            "{:?}",
            outcome.warnings
        );
    }

    #[test]
    fn digest_and_ntlm_auth_import_on_requests_and_collections() {
        let outcome = import(
            r#"{
              "opencollection": "1.0.0",
              "info": {"name": "C"},
              "request": {"auth": {"type": "ntlm", "username": "coll-user",
                                   "password": "coll-pass", "domain": "CORP"}},
              "items": [
                {"info": {"name": "Digest", "type": "http"},
                 "http": {"method": "GET", "url": "https://x.io/digest",
                          "auth": {"type": "digest", "username": "du", "password": "dp"}}},
                {"info": {"name": "NTLM", "type": "http"},
                 "http": {"method": "GET", "url": "https://x.io/ntlm",
                          "auth": {"type": "ntlm", "username": "nu",
                                   "password": "np", "domain": "DOM"}}},
                {"info": {"name": "Folder", "type": "folder"},
                 "request": {"auth": {"type": "digest", "username": "fu", "password": "fp"}},
                 "items": [{"info": {"name": "Inner", "type": "http"},
                            "http": {"method": "GET", "url": "https://x.io/inner"}}]}
              ]
            }"#,
        )
        .unwrap();
        assert!(
            !outcome
                .warnings
                .iter()
                .any(|w| w.contains("digest") || w.contains("ntlm")),
            "{:?}",
            outcome.warnings
        );
        let ic = &outcome.collections[0];
        let collection_auth = &ic.collection.settings.as_deref().unwrap().auth;
        assert_eq!(collection_auth.auth_type, AuthType::Ntlm);
        assert_eq!(
            (
                collection_auth.ntlm_username.as_str(),
                collection_auth.ntlm_password.as_str(),
                collection_auth.ntlm_domain.as_str(),
            ),
            ("coll-user", "coll-pass", "CORP")
        );

        let digest = ic.requests.iter().find(|r| r.name == "Digest").unwrap();
        assert_eq!(
            (
                digest.auth_type.clone(),
                digest.digest_username.as_str(),
                digest.digest_password.as_str(),
            ),
            (AuthType::Digest, "du", "dp")
        );
        let ntlm = ic.requests.iter().find(|r| r.name == "NTLM").unwrap();
        assert_eq!(ntlm.auth_type, AuthType::Ntlm);
        assert_eq!(
            (
                ntlm.ntlm_username.as_str(),
                ntlm.ntlm_password.as_str(),
                ntlm.ntlm_domain.as_str(),
            ),
            ("nu", "np", "DOM")
        );
        let folder_auth = ic.groups[0].auth.as_ref().unwrap();
        assert_eq!(
            (
                folder_auth.auth_type.clone(),
                folder_auth.digest_username.as_str(),
                folder_auth.digest_password.as_str(),
            ),
            (AuthType::Digest, "fu", "fp")
        );
    }

    #[test]
    fn legacy_tagged_auth_and_typed_variables_are_read() {
        let outcome = import(
            r#"{
              "opencollection": "1.0.0",
              "info": {"name": "C"},
              "request": {"variables": [
                  {"name": "count", "value": {"type": "number", "data": "4"}},
                  {"name": "flag", "value": [{"title": "a", "value": "no"}, {"title": "b", "selected": true, "value": {"type": "boolean", "data": "true"}}]},
                  {"secret": true, "name": "token", "type": "string"}
              ]},
              "items": [{"info": {"name": "R", "type": "http"},
                         "http": {"method": "GET", "url": "https://x.io",
                                  "auth": {"basic": {"username": "u", "password": "p"}}}}]
            }"#,
        )
        .unwrap();
        let ic = &outcome.collections[0];
        let vars = &ic.collection.variables;
        assert_eq!(
            vars.iter()
                .map(|v| (v.key.as_str(), v.value.as_str(), v.kind, v.secret))
                .collect::<Vec<_>>(),
            [
                ("count", "4", VariableKind::Number, false),
                ("flag", "true", VariableKind::Boolean, false),
                ("token", "", VariableKind::String, true),
            ]
        );
        assert_eq!(ic.requests[0].auth_type, AuthType::Basic);
        assert_eq!(ic.requests[0].basic_user, "u");
        assert_eq!(ic.requests[0].basic_pass, "p");
    }
}
