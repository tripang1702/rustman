use std::collections::HashMap;

use serde_json::Value;

use rustman_core::domain::{
    collection::{Collection, CollectionAuth, CollectionSettings, SavedRequest},
    group::ImportedCollection,
    request::{
        ApiKeyLocation, AuthType, BodyType, HttpMethod, KeyValue, OAuth2Grant, TokenPlacement,
    },
};
use rustman_core::url::percent_encode;

use super::{ImportOutcome, yaml};

type BodyOf = fn(&Value) -> (String, BodyType);

/// An OpenAPI 3.x or Swagger 2.0 spec (JSON or YAML) as one collection with
/// a request per operation.
pub fn import(input: &str) -> Result<ImportOutcome, String> {
    let v = parse_spec(input).map_err(|e| format!("Not a valid OpenAPI/Swagger file: {e}"))?;

    let obj = v.as_object().ok_or("spec must be a JSON object")?;
    let (base_url, body_of): (String, BodyOf) = if obj.contains_key("openapi") {
        (extract_base_url_oas3(&v), extract_request_body_oas3)
    } else if obj.contains_key("swagger") {
        (extract_base_url_swagger(&v), extract_request_body_swagger)
    } else {
        return Err("not an OpenAPI or Swagger spec (missing 'openapi' or 'swagger' key)".into());
    };

    let info = v
        .get("info")
        .and_then(Value::as_object)
        .ok_or("missing 'info'")?;
    let name = info
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Imported API")
        .to_owned();
    let paths = v
        .get("paths")
        .and_then(Value::as_object)
        .ok_or("missing 'paths'")?;

    let mut collection = Collection::new(name.clone());
    v.get("info")
        .and_then(|info| info.get("description"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .clone_into(&mut collection.description);
    let mut outcome = ImportOutcome::default();
    let schemes = if obj.contains_key("openapi") {
        parse_oas3_schemes(&v)
    } else {
        parse_swagger_schemes(&v)
    };
    let global_security = v
        .get("security")
        .map(|security| resolve_security(security, &schemes));
    if let Some(SecurityChoice::Auth { scheme, scopes }) = global_security.as_ref() {
        let mut auth = CollectionAuth::default();
        scheme.apply_collection(&mut auth, scopes);
        collection.settings = Some(Box::new(CollectionSettings {
            auth,
            ..CollectionSettings::default()
        }));
    }
    let requests = walk_paths(
        &collection.id,
        &base_url,
        paths,
        body_of,
        &schemes,
        global_security.as_ref(),
        &mut outcome,
    );
    outcome.collections.push(ImportedCollection {
        collection,
        requests,
        groups: Vec::new(),
    });
    Ok(outcome)
}

/// JSON, or else YAML. A file that opens like JSON is held to JSON, so its
/// error says what is wrong with it as JSON.
fn parse_spec(input: &str) -> Result<Value, String> {
    match serde_json::from_str(input) {
        Ok(v) => Ok(v),
        Err(e) if input.trim_start().starts_with(['{', '[']) => Err(format!("Not valid JSON: {e}")),
        Err(_) => yaml::to_json(input).map_err(|e| format!("Not JSON or YAML: {e}")),
    }
}

// ── OpenAPI 3.x ───────────────────────────────────────────────────────────────

fn extract_base_url_oas3(v: &Value) -> String {
    v.get("servers")
        .and_then(|s| s.as_array())
        .and_then(|a| a.first())
        .and_then(|s| s.get("url"))
        .and_then(|u| u.as_str())
        .map(|u| u.trim_end_matches('/').to_owned())
        .unwrap_or_default()
}

fn extract_request_body_oas3(op: &Value) -> (String, BodyType) {
    let Some(content) = op
        .get("requestBody")
        .and_then(|b| b.get("content"))
        .and_then(Value::as_object)
    else {
        return (String::new(), BodyType::None);
    };
    let preferred = ["application/json", "*/*", "text/plain"];
    for mt in &preferred {
        if let Some(media) = content.get(*mt) {
            let example = build_example_from_schema(media.get("schema"));
            if !example.is_empty() {
                let bt = if *mt == "application/json" || mt.ends_with("+json") {
                    BodyType::Json
                } else {
                    BodyType::Text
                };
                return (example, bt);
            }
        }
    }
    if let Some((_, media)) = content.iter().next() {
        let example = build_example_from_schema(media.get("schema"));
        if !example.is_empty() {
            return (example, BodyType::Json);
        }
    }
    (String::new(), BodyType::None)
}

// ── Swagger 2.0 ───────────────────────────────────────────────────────────────

fn extract_base_url_swagger(v: &Value) -> String {
    let scheme = v
        .get("schemes")
        .and_then(|s| s.as_array())
        .and_then(|a| a.first())
        .and_then(|s| s.as_str())
        .unwrap_or("https");
    let host = v.get("host").and_then(|h| h.as_str()).unwrap_or("");
    let base = v.get("basePath").and_then(|b| b.as_str()).unwrap_or("");
    if host.is_empty() {
        String::new()
    } else {
        format!("{scheme}://{host}{base}")
            .trim_end_matches('/')
            .to_owned()
    }
}

fn extract_request_body_swagger(op: &Value) -> (String, BodyType) {
    let Some(params) = op.get("parameters").and_then(Value::as_array) else {
        return (String::new(), BodyType::None);
    };
    for p in params {
        if p.get("in").and_then(|i| i.as_str()) == Some("body") {
            let schema = p.get("schema");
            let example = build_example_from_schema(schema);
            if !example.is_empty() {
                return (example, BodyType::Json);
            }
        }
    }
    (String::new(), BodyType::None)
}

// ── Shared ────────────────────────────────────────────────────────────────────

/// One request per operation, the query folded into the URL. Warnings and
/// each request's `operationId` go to `outcome`.
#[allow(clippy::too_many_arguments)]
fn walk_paths(
    col_id: &str,
    base_url: &str,
    paths: &serde_json::Map<String, Value>,
    body_of: BodyOf,
    schemes: &HashMap<String, SecurityScheme>,
    global_security: Option<&SecurityChoice>,
    outcome: &mut ImportOutcome,
) -> Vec<SavedRequest> {
    const METHODS: [&str; 8] = [
        "get", "post", "put", "patch", "delete", "head", "options", "trace",
    ];
    let mut out = Vec::new();
    for (path, path_item) in paths {
        let Some(po) = path_item.as_object() else {
            continue;
        };
        for method_str in METHODS {
            let Some(op) = po.get(method_str) else {
                continue;
            };
            let label = format!("{} {path}", method_str.to_uppercase());
            let name = op
                .get("summary")
                .or_else(|| op.get("operationId"))
                .and_then(Value::as_str)
                .map_or_else(|| label.clone(), str::to_owned);
            let mut req = SavedRequest::new_in(col_id.to_owned(), name.clone());
            op.get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .clone_into(&mut req.description);
            req.method = method_str.parse().unwrap_or_else(|_| {
                outcome.warnings.push(format!(
                    "{label} uses a method Rustman can't send, so it was imported as GET"
                ));
                HttpMethod::Get
            });
            req.url = operation_url(base_url, path, op);
            req.headers = extract_headers(op);
            (req.body, req.body_type) = body_of(op);
            let security = match op.get("security") {
                Some(security) => resolve_security(security, schemes),
                None => global_security.cloned().unwrap_or(SecurityChoice::None),
            };
            match security {
                SecurityChoice::Auth { scheme, scopes } => {
                    scheme.apply_request(&mut req, &scopes);
                }
                SecurityChoice::Unsupported(kind) => {
                    outcome.warnings.push(format!(
                        "\"{name}\" uses {kind} auth, which Rustman doesn't import yet, so it was imported without auth"
                    ));
                }
                SecurityChoice::None => {}
            }
            if let Some(operation_id) = op.get("operationId").and_then(Value::as_str) {
                outcome
                    .operation_ids
                    .insert(req.id.clone(), operation_id.to_owned());
            }
            out.push(req);
        }
    }
    out
}

fn operation_url(base_url: &str, path: &str, op: &Value) -> String {
    let mut url = format!("{base_url}{path}");
    let raw_params = op.get("parameters").and_then(Value::as_array);
    let query: Vec<String> = extract_kv_params(raw_params, "query")
        .iter()
        .filter(|p| p.enabled)
        .map(|p| format!("{}={}", percent_encode(&p.key), percent_encode(&p.value)))
        .collect();
    if !query.is_empty() {
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str(&query.join("&"));
    }
    url
}

fn extract_kv_params(raw: Option<&Vec<Value>>, in_type: &str) -> Vec<KeyValue> {
    let Some(arr) = raw else { return vec![] };
    arr.iter()
        .filter(|p| p.get("in").and_then(|i| i.as_str()) == Some(in_type))
        .map(|p| {
            let name = p.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let example = p
                .get("example")
                .or_else(|| p.get("schema").and_then(|s| s.get("default")))
                .or_else(|| p.get("schema").and_then(|s| s.get("example")));
            let value = example.and_then(value_to_string).unwrap_or_default();
            let required = p
                .get("required")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            KeyValue {
                id: uuid::Uuid::new_v4().to_string(),
                key: name.to_owned(),
                value,
                enabled: required,
            }
        })
        .collect()
}

fn extract_headers(op: &Value) -> Vec<KeyValue> {
    let raw = op.get("parameters").and_then(|p| p.as_array());
    let Some(arr) = raw else { return vec![] };
    arr.iter()
        .filter(|p| p.get("in").and_then(|i| i.as_str()) == Some("header"))
        .map(|p| {
            let name = p.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let example = p
                .get("example")
                .or_else(|| p.get("schema").and_then(|s| s.get("default")));
            let value = example.and_then(value_to_string).unwrap_or_default();
            let required = p
                .get("required")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            KeyValue {
                id: uuid::Uuid::new_v4().to_string(),
                key: name.to_owned(),
                value,
                enabled: required,
            }
        })
        .collect()
}

/// Build a minimal JSON example body from a schema object.
fn build_example_from_schema(schema: Option<&Value>) -> String {
    let Some(s) = schema else {
        return String::new();
    };
    let example = match s.get("type").and_then(|t| t.as_str()) {
        Some("object") => {
            let mut map = serde_json::Map::new();
            if let Some(props) = s.get("properties").and_then(|p| p.as_object()) {
                for (k, v) in props {
                    let val = schema_to_example(v);
                    map.insert(k.clone(), val);
                }
            }
            serde_json::Value::Object(map)
        }
        Some("array") => {
            let items = s.get("items");
            let item = items.and_then(|i| {
                let ex = build_example_from_schema(Some(i));
                if ex.is_empty() {
                    None
                } else {
                    serde_json::from_str(&ex).ok()
                }
            });
            serde_json::Value::Array(item.into_iter().collect())
        }
        Some("string") => serde_json::Value::String(
            s.get("example")
                .and_then(|e| e.as_str())
                .unwrap_or("string")
                .to_owned(),
        ),
        Some("number" | "integer") => s
            .get("example")
            .cloned()
            .unwrap_or(serde_json::Value::Number(serde_json::Number::from(0))),
        Some("boolean") => s
            .get("example")
            .and_then(serde_json::Value::as_bool)
            .map_or(serde_json::Value::Bool(false), serde_json::Value::Bool),
        _ => s
            .get("example")
            .or_else(|| s.get("default"))
            .cloned()
            .unwrap_or(serde_json::Value::Null),
    };
    serde_json::to_string_pretty(&example).expect("a JSON value always serializes")
}

fn schema_to_example(s: &Value) -> Value {
    // References aren't resolved; a placeholder keeps the example valid.
    if s.get("$ref").is_some() {
        return Value::String("string".to_owned());
    }
    match s.get("type").and_then(|t| t.as_str()) {
        Some("object") => {
            let mut map = serde_json::Map::new();
            if let Some(props) = s.get("properties").and_then(|p| p.as_object()) {
                for (k, v) in props {
                    map.insert(k.clone(), schema_to_example(v));
                }
            }
            Value::Object(map)
        }
        Some("array") => {
            let item = s.get("items").map(schema_to_example);
            Value::Array(item.into_iter().collect())
        }
        Some("string") => Value::String(
            s.get("example")
                .and_then(|e| e.as_str())
                .unwrap_or("string")
                .to_owned(),
        ),
        Some("number" | "integer") => s
            .get("example")
            .cloned()
            .unwrap_or(Value::Number(serde_json::Number::from(0))),
        Some("boolean") => s
            .get("example")
            .and_then(serde_json::Value::as_bool)
            .map_or(Value::Bool(false), Value::Bool),
        _ => s
            .get("example")
            .or_else(|| s.get("default"))
            .cloned()
            .unwrap_or(Value::Null),
    }
}

fn value_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null => Some(String::new()),
        _ => Some(v.to_string()),
    }
}

// ── Security schemes ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
enum SecurityScheme {
    Basic,
    Bearer,
    ApiKey {
        name: String,
        location: ApiKeyLocation,
    },
    OAuth2 {
        grant: OAuth2Grant,
        authorization_url: String,
        access_token_url: String,
        refresh_token_url: String,
        scope: String,
    },
    Unsupported(String),
}

#[derive(Debug, Clone)]
enum SecurityChoice {
    None,
    Auth {
        scheme: SecurityScheme,
        scopes: Vec<String>,
    },
    Unsupported(String),
}

impl SecurityScheme {
    fn apply_request(&self, req: &mut SavedRequest, required_scopes: &[String]) {
        match self {
            Self::Basic => {
                req.auth_type = AuthType::Basic;
                req.basic_user.clear();
                req.basic_pass.clear();
            }
            Self::Bearer => {
                req.auth_type = AuthType::Bearer;
                req.bearer_token.clear();
            }
            Self::ApiKey { name, location } => {
                req.auth_type = AuthType::ApiKey;
                req.api_key_name.clone_from(name);
                req.api_key_value.clear();
                req.api_key_location = *location;
            }
            Self::OAuth2 {
                grant,
                authorization_url,
                access_token_url,
                refresh_token_url,
                scope,
            } => {
                req.auth_type = AuthType::OAuth2;
                req.oauth2_grant = *grant;
                req.oauth2_authorization_url.clone_from(authorization_url);
                req.oauth2_access_token_url.clone_from(access_token_url);
                req.oauth2_refresh_token_url.clone_from(refresh_token_url);
                req.oauth2_scope = chosen_scope(scope, required_scopes);
                req.oauth2_token_placement = TokenPlacement::Header;
            }
            Self::Unsupported(_) => {}
        }
    }

    fn apply_collection(&self, auth: &mut CollectionAuth, required_scopes: &[String]) {
        match self {
            Self::Basic => {
                auth.auth_type = AuthType::Basic;
            }
            Self::Bearer => {
                auth.auth_type = AuthType::Bearer;
            }
            Self::ApiKey { name, location } => {
                auth.auth_type = AuthType::ApiKey;
                auth.api_key_name.clone_from(name);
                auth.api_key_location = *location;
            }
            Self::OAuth2 {
                grant,
                authorization_url,
                access_token_url,
                refresh_token_url,
                scope,
            } => {
                auth.auth_type = AuthType::OAuth2;
                auth.oauth2_grant = *grant;
                auth.oauth2_authorization_url.clone_from(authorization_url);
                auth.oauth2_access_token_url.clone_from(access_token_url);
                auth.oauth2_refresh_token_url.clone_from(refresh_token_url);
                auth.oauth2_scope = chosen_scope(scope, required_scopes);
                auth.oauth2_token_placement = TokenPlacement::Header;
            }
            Self::Unsupported(_) => {}
        }
    }
}

fn chosen_scope(scheme_scope: &str, required: &[String]) -> String {
    let required = required
        .iter()
        .filter(|scope| !scope.trim().is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    if required.is_empty() {
        scheme_scope.to_owned()
    } else {
        required
    }
}

fn parse_oas3_schemes(v: &Value) -> HashMap<String, SecurityScheme> {
    let mut map = HashMap::new();
    let Some(schemes) = v
        .get("components")
        .and_then(|c| c.get("securitySchemes"))
        .and_then(Value::as_object)
    else {
        return map;
    };
    for (name, def) in schemes {
        map.insert(name.clone(), oas3_scheme(def));
    }
    map
}

fn oas3_scheme(def: &Value) -> SecurityScheme {
    let kind = def
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    match kind.as_str() {
        "http" => {
            let scheme = def
                .get("scheme")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_ascii_lowercase();
            match scheme.as_str() {
                "bearer" => SecurityScheme::Bearer,
                "basic" => SecurityScheme::Basic,
                "" => SecurityScheme::Unsupported("HTTP".to_owned()),
                other => SecurityScheme::Unsupported(format!("HTTP {other}")),
            }
        }
        "apikey" => api_key_scheme(def),
        "oauth2" => oas3_oauth2(def),
        "openidconnect" => SecurityScheme::Unsupported("OpenID Connect".to_owned()),
        "mutualtls" => SecurityScheme::Unsupported("mutual TLS".to_owned()),
        other => SecurityScheme::Unsupported(if other.is_empty() {
            "unknown".to_owned()
        } else {
            other.to_owned()
        }),
    }
}

fn api_key_scheme(def: &Value) -> SecurityScheme {
    let name = def
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let location = def.get("in").and_then(Value::as_str).unwrap_or("header");
    match location.to_ascii_lowercase().as_str() {
        "query" => SecurityScheme::ApiKey {
            name,
            location: ApiKeyLocation::Query,
        },
        "header" => SecurityScheme::ApiKey {
            name,
            location: ApiKeyLocation::Header,
        },
        other => SecurityScheme::Unsupported(format!("API key in {other}")),
    }
}

fn scope_names(def: &Value) -> String {
    def.get("scopes")
        .and_then(Value::as_object)
        .map(|scopes| scopes.keys().cloned().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

fn oas3_oauth2(def: &Value) -> SecurityScheme {
    let Some(flows) = def.get("flows").and_then(Value::as_object) else {
        return SecurityScheme::Unsupported("OAuth 2.0".to_owned());
    };
    let text = |flow: &Value, key: &str| {
        flow.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    for (key, grant) in [
        ("clientCredentials", OAuth2Grant::ClientCredentials),
        ("password", OAuth2Grant::Password),
        ("authorizationCode", OAuth2Grant::AuthorizationCode),
        ("implicit", OAuth2Grant::AuthorizationCode),
    ] {
        let Some(flow) = flows.get(key) else {
            continue;
        };
        let authorization_url = if grant == OAuth2Grant::AuthorizationCode {
            text(flow, "authorizationUrl")
        } else {
            String::new()
        };
        return SecurityScheme::OAuth2 {
            grant,
            authorization_url,
            access_token_url: text(flow, "tokenUrl"),
            refresh_token_url: text(flow, "refreshUrl"),
            scope: scope_names(flow),
        };
    }
    SecurityScheme::Unsupported("OAuth 2.0".to_owned())
}

fn parse_swagger_schemes(v: &Value) -> HashMap<String, SecurityScheme> {
    let mut map = HashMap::new();
    let Some(schemes) = v.get("securityDefinitions").and_then(Value::as_object) else {
        return map;
    };
    for (name, def) in schemes {
        map.insert(name.clone(), swagger_scheme(def));
    }
    map
}

fn swagger_scheme(def: &Value) -> SecurityScheme {
    let kind = def
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    match kind.as_str() {
        "basic" => SecurityScheme::Basic,
        "apikey" => api_key_scheme(def),
        "oauth2" => {
            let flow = def
                .get("flow")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_ascii_lowercase();
            let authorization_url = def
                .get("authorizationUrl")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let access_token_url = def
                .get("tokenUrl")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let grant = match flow.as_str() {
                "application" => OAuth2Grant::ClientCredentials,
                "password" => OAuth2Grant::Password,
                "accesscode" | "implicit" => OAuth2Grant::AuthorizationCode,
                _ => return SecurityScheme::Unsupported("OAuth 2.0".to_owned()),
            };
            SecurityScheme::OAuth2 {
                grant,
                authorization_url: if grant == OAuth2Grant::AuthorizationCode {
                    authorization_url
                } else {
                    String::new()
                },
                access_token_url,
                refresh_token_url: String::new(),
                scope: scope_names(def),
            }
        }
        other => SecurityScheme::Unsupported(if other.is_empty() {
            "unknown".to_owned()
        } else {
            other.to_owned()
        }),
    }
}

fn resolve_security(value: &Value, schemes: &HashMap<String, SecurityScheme>) -> SecurityChoice {
    let Some(requirements) = value.as_array() else {
        return SecurityChoice::None;
    };
    let mut unsupported = None;
    for requirement in requirements {
        let Some(obj) = requirement.as_object() else {
            continue;
        };
        if obj.is_empty() {
            return SecurityChoice::None;
        }
        for (name, scopes) in obj {
            let Some(scheme) = schemes.get(name) else {
                continue;
            };
            match scheme {
                SecurityScheme::Unsupported(kind) => {
                    unsupported.get_or_insert_with(|| kind.clone());
                }
                _ => {
                    let scopes = scopes
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    return SecurityChoice::Auth {
                        scheme: scheme.clone(),
                        scopes,
                    };
                }
            }
        }
    }
    unsupported.map_or(SecurityChoice::None, SecurityChoice::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn import(input: &str) -> Result<Vec<ImportedCollection>, String> {
        super::import(input).map(|outcome| outcome.collections)
    }

    #[test]
    fn unsupported_methods_import_as_get_with_a_warning() {
        let spec = r#"{"openapi": "3.0.0", "info": {"title": "T"},
            "paths": {"/debug": {"trace": {"summary": "Trace it"}}}}"#;
        let outcome = super::import(spec).unwrap();
        assert_eq!(outcome.collections[0].requests[0].method, HttpMethod::Get);
        assert_eq!(
            outcome.warnings,
            ["TRACE /debug uses a method Rustman can't send, so it was imported as GET"]
        );
    }

    #[test]
    fn operation_ids_are_kept_by_request_id() {
        let spec = r#"{"openapi": "3.0.0", "info": {"title": "T"}, "paths": {
            "/pets": {"get": {"operationId": "listPets", "summary": "List"}, "post": {}}}}"#;
        let outcome = super::import(spec).unwrap();
        let requests = &outcome.collections[0].requests;
        assert_eq!(requests.len(), 2);
        let ids: Vec<(&str, &str)> = outcome
            .operation_ids
            .iter()
            .map(|(id, op)| (id.as_str(), op.as_str()))
            .collect();
        assert_eq!(ids, [(requests[0].id.as_str(), "listPets")]);
    }

    #[test]
    fn real_petstore_oas3() {
        let spec = include_str!("../../tests/fixtures/petstore-oas3.json");
        let result = import(spec);
        assert!(result.is_ok(), "OAS3 Petstore failed: {:?}", result.err());
        let data = result.unwrap();
        assert_eq!(data[0].collection.name, "Swagger Petstore");
        assert!(
            data[0].requests.len() >= 2,
            "expected >= 2 requests, got {}",
            data[0].requests.len()
        );
        let get_pets = &data[0].requests[0];
        assert_eq!(get_pets.method.as_str(), "GET");
        assert!(get_pets.url.contains("petstore.swagger.io"));
        assert!(get_pets.url.contains("/pets"));
    }

    #[test]
    fn real_openapi_generator_sample() {
        let spec = include_str!("../../tests/fixtures/storefront-oas3.json");
        let result = import(spec);
        assert!(result.is_ok(), "Storefront OAS3 failed: {:?}", result.err());
        let data = result.unwrap();
        assert_eq!(data[0].collection.name, "E-commerce API");
        assert!(
            data[0].requests.len() >= 3,
            "expected >= 3 endpoints, got {}",
            data[0].requests.len()
        );
    }

    #[test]
    fn real_petstore_swagger2() {
        let spec = include_str!("../../tests/fixtures/petstore-swagger2.json");
        let result = import(spec);
        assert!(
            result.is_ok(),
            "Swagger 2 Petstore failed: {:?}",
            result.err()
        );
        let data = result.unwrap();
        assert_eq!(data[0].collection.name, "Swagger Petstore");
        assert!(
            data[0].requests.len() > 10,
            "expected many endpoints, got {}",
            data[0].requests.len()
        );
        let has_full_url = data[0]
            .requests
            .iter()
            .any(|r| r.url.contains("petstore.swagger.io"));
        assert!(has_full_url, "expected full URL with host");
    }

    #[test]
    fn openapi_v3_simple() {
        let yaml = r#"
openapi: "3.0.0"
info:
  title: Pet Store
  version: "1.0"
paths:
  /pets:
    get:
      summary: List all pets
      parameters:
        - name: limit
          in: query
          schema:
            type: integer
      responses:
        "200":
          description: OK
    post:
      summary: Create a pet
      requestBody:
        content:
          application/json:
            schema:
              type: object
              properties:
                name:
                  type: string
                species:
                  type: string
      responses:
        "201":
          description: Created
  /pets/{id}:
    get:
      summary: Get pet by ID
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: string
      responses:
        "200":
          description: OK
"#;
        let result = import(yaml);
        assert!(result.is_ok(), "import failed: {:?}", result.err());
        let data = result.unwrap();
        assert_eq!(data.len(), 1);
        let ic = &data[0];
        let col = &ic.collection;
        let reqs = &ic.requests;
        assert_eq!(col.name, "Pet Store");
        assert_eq!(reqs.len(), 3);
        // GET /pets
        assert_eq!(reqs[0].method.as_str(), "GET");
        assert!(reqs[0].url.contains("/pets"));
        // POST /pets has JSON body
        assert_eq!(reqs[1].method.as_str(), "POST");
        assert_eq!(reqs[1].body_type, BodyType::Json);
        assert!(reqs[1].body.contains("name"));
        // GET /pets/{id}
        assert_eq!(reqs[2].method.as_str(), "GET");
        assert!(reqs[2].url.contains("/pets/%7Bid%7D") || reqs[2].url.contains("/pets/{id}"));
    }

    #[test]
    fn swagger_v2_simple() {
        let json = r#"{
  "swagger": "2.0",
  "info": { "title": "User API", "version": "1.0" },
  "host": "api.example.com",
  "basePath": "/v1",
  "paths": {
    "/users": {
      "get": {
        "summary": "List users",
        "parameters": [
          { "name": "page", "in": "query", "type": "integer", "required": false }
        ],
        "responses": { "200": { "description": "OK" } }
      }
    }
  }
}"#;
        let result = import(json);
        assert!(result.is_ok(), "import failed: {:?}", result.err());
        let data = result.unwrap();
        assert_eq!(data.len(), 1);
        let ic = &data[0];
        let col = &ic.collection;
        let reqs = &ic.requests;
        assert_eq!(col.name, "User API");
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].url.starts_with("https://api.example.com/v1/users"));
    }

    #[test]
    fn rejects_invalid_json() {
        let err = import("not json").unwrap_err();
        assert!(err.contains("JSON") || err.contains("YAML"));
    }
}

#[cfg(test)]
mod auth_tests {
    use super::*;

    fn request<'a>(ic: &'a ImportedCollection, name: &str) -> &'a SavedRequest {
        ic.requests
            .iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| {
                panic!(
                    "missing request {name}: {:?}",
                    ic.requests.iter().map(|r| &r.name).collect::<Vec<_>>()
                )
            })
    }

    #[test]
    fn oas3_security_schemes_map_to_request_and_collection_auth() {
        let outcome = import(include_str!("../../tests/fixtures/openapi-security.json")).unwrap();
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        let ic = &outcome.collections[0];
        assert_eq!(ic.requests.len(), 6);

        let collection_auth = &ic.collection.settings.as_deref().unwrap().auth;
        assert_eq!(collection_auth.auth_type, AuthType::Bearer);
        assert!(collection_auth.bearer_token.is_empty());

        let list = request(ic, "List products");
        assert_eq!(list.auth_type, AuthType::Bearer);
        assert!(list.bearer_token.is_empty());

        let create = request(ic, "Create product");
        assert_eq!(create.auth_type, AuthType::Basic);
        assert!(create.basic_user.is_empty());
        assert!(create.basic_pass.is_empty());

        let get = request(ic, "Get product");
        assert_eq!(get.auth_type, AuthType::ApiKey);
        assert_eq!(get.api_key_name, "api_key");
        assert_eq!(get.api_key_location, ApiKeyLocation::Query);
        assert!(get.api_key_value.is_empty());

        let delete = request(ic, "Delete product");
        assert_eq!(delete.auth_type, AuthType::ApiKey);
        assert_eq!(delete.api_key_name, "X-API-Key");
        assert_eq!(delete.api_key_location, ApiKeyLocation::Header);

        let reports = request(ic, "Reports");
        assert_eq!(reports.auth_type, AuthType::OAuth2);
        assert_eq!(reports.oauth2_grant, OAuth2Grant::ClientCredentials);
        assert_eq!(
            reports.oauth2_access_token_url,
            "https://auth.example.com/token"
        );
        assert_eq!(
            reports.oauth2_refresh_token_url,
            "https://auth.example.com/refresh"
        );
        assert_eq!(reports.oauth2_scope, "read");
        assert!(reports.oauth2_client_id.is_empty());

        let public = request(ic, "Public");
        assert_eq!(
            public.auth_type,
            AuthType::None,
            "explicit empty security opts out"
        );
    }

    #[test]
    fn swagger2_security_definitions_map_to_auth() {
        let spec = r#"{
          "swagger": "2.0",
          "info": {"title": "Legacy", "version": "1"},
          "securityDefinitions": {
            "basic": {"type": "basic"},
            "headerKey": {"type": "apiKey", "in": "header", "name": "X-Key"},
            "queryKey": {"type": "apiKey", "in": "query", "name": "key"},
            "oauth": {
              "type": "oauth2",
              "flow": "accessCode",
              "authorizationUrl": "https://auth.example/authorize",
              "tokenUrl": "https://auth.example/token",
              "scopes": {"read": "Read", "write": "Write"}
            }
          },
          "paths": {
            "/a": {"get": {"summary": "A", "security": [{"basic": []}]}},
            "/b": {"get": {"summary": "B", "security": [{"headerKey": []}]}},
            "/c": {"get": {"summary": "C", "security": [{"queryKey": []}]}},
            "/d": {"get": {"summary": "D", "security": [{"oauth": ["write"]}]}}
          }
        }"#;
        let outcome = import(spec).unwrap();
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        let ic = &outcome.collections[0];
        assert_eq!(request(ic, "A").auth_type, AuthType::Basic);
        let b = request(ic, "B");
        assert_eq!(b.auth_type, AuthType::ApiKey);
        assert_eq!(
            (b.api_key_name.as_str(), b.api_key_location),
            ("X-Key", ApiKeyLocation::Header)
        );
        let c = request(ic, "C");
        assert_eq!(
            (c.api_key_name.as_str(), c.api_key_location),
            ("key", ApiKeyLocation::Query)
        );
        let d = request(ic, "D");
        assert_eq!(d.auth_type, AuthType::OAuth2);
        assert_eq!(d.oauth2_grant, OAuth2Grant::AuthorizationCode);
        assert_eq!(d.oauth2_authorization_url, "https://auth.example/authorize");
        assert_eq!(d.oauth2_access_token_url, "https://auth.example/token");
        assert_eq!(d.oauth2_scope, "write");
    }

    #[test]
    fn unsupported_security_schemes_warn_and_leave_the_request_without_auth() {
        let spec = r#"{
          "openapi": "3.0.3",
          "info": {"title": "T", "version": "1"},
          "components": {"securitySchemes": {
            "digest": {"type": "http", "scheme": "digest"},
            "openid": {"type": "openIdConnect", "openIdConnectUrl": "https://x.io/.well-known/openid-configuration"}
          }},
          "paths": {"/a": {"get": {"summary": "A", "security": [{"digest": []}]}},
                     "/b": {"get": {"summary": "B", "security": [{"openid": []}]}}}
        }"#;
        let outcome = import(spec).unwrap();
        let ic = &outcome.collections[0];
        assert_eq!(request(ic, "A").auth_type, AuthType::None);
        assert_eq!(request(ic, "B").auth_type, AuthType::None);
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.contains("HTTP digest auth")),
            "{:?}",
            outcome.warnings
        );
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.contains("OpenID Connect")),
            "{:?}",
            outcome.warnings
        );
    }
}
