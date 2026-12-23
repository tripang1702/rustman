//! Collections as OpenAPI 3.0 documents.
//!
//! The export is lossy, as an OpenAPI document describes an API contract
//! rather than concrete requests: scripts, variables, request names and
//! disabled rows are dropped, a second request for the same path and method
//! is skipped, Cookie, JWT, WSSE and AWS `SigV4` auth have no OpenAPI security
//! scheme, and credentials are not part of a security scheme (OpenAPI
//! records where the key goes, not its value).

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use rustman_core::domain::{
    collection::{CollectionAuth, SavedRequest},
    group::ImportedCollection,
    model::{AuthKind, AuthSettings},
    request::{
        ApiKeyLocation, AuthType, BodyType, FormFieldType, OAuth2Grant, graphql_body,
        reconcile_url_params,
    },
};

use crate::import::ExportOptions;

/// `imported` as an OpenAPI 3.0.3 JSON document. Credentials are left out
/// unless `options.include_secrets` is on; OpenAPI has no scheme value
/// fields either way.
#[allow(clippy::too_many_lines)]
pub fn export(imported: &ImportedCollection, options: ExportOptions) -> String {
    let imported = options.apply(imported);
    let mut paths = Map::new();
    let mut servers: Vec<String> = Vec::new();
    let mut schemes = SecuritySchemes::default();
    let collection_auth = collection_scheme(&imported);

    for request in imported.all_requests() {
        let scheme = request_scheme(request, &imported, collection_auth.as_ref());
        let security = scheme.as_ref().map(|scheme| schemes.reference(scheme));
        let (origin, path, path_params) = split_url(&request.url);
        if let Some(origin) = origin.as_ref()
            && !servers.contains(origin)
        {
            servers.push(origin.clone());
        }
        let (_, params) = reconcile_url_params(&request.url, &request.params);
        let mut operation = Map::new();
        operation.insert("summary".into(), json!(request.name));
        if !request.description.is_empty() {
            operation.insert("description".into(), json!(request.description));
        }
        let mut parameters = Vec::new();
        for name in path_params {
            parameters.push(json!({
                "name": name,
                "in": "path",
                "required": true,
                "schema": { "type": "string" },
            }));
        }
        for param in &params {
            if !param.enabled || param.is_blank() {
                continue;
            }
            parameters.push(json!({
                "name": param.key,
                "in": "query",
                "required": false,
                "schema": { "type": "string" },
                "example": param.value,
            }));
        }
        for header in &request.headers {
            if !header.enabled || header.key.trim().is_empty() {
                continue;
            }
            let key = header.key.trim();
            if key.eq_ignore_ascii_case("content-type")
                || key.eq_ignore_ascii_case("authorization")
                || key.eq_ignore_ascii_case("cookie")
            {
                continue;
            }
            parameters.push(json!({
                "name": key,
                "in": "header",
                "required": false,
                "schema": { "type": "string" },
                "example": header.value,
            }));
        }
        if !parameters.is_empty() {
            operation.insert("parameters".into(), Value::Array(parameters));
        }
        if let Some(body) = export_body(request) {
            operation.insert("requestBody".into(), body);
        }
        if let Some(security) = security {
            operation.insert("security".into(), security);
        }
        if let Some(origin) = origin
            && servers.first().is_some_and(|first| first != &origin)
        {
            operation.insert("servers".into(), json!([{ "url": origin }]));
        }
        let method = request.method.as_str().to_ascii_lowercase();
        let path_item = paths
            .entry(path)
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(path_item) = path_item.as_object_mut() {
            path_item.entry(method).or_insert(Value::Object(operation));
        }
    }

    let mut root = Map::new();
    root.insert("openapi".into(), json!("3.0.3"));
    let mut info = json!({
        "title": imported.collection.name,
        "version": "1.0.0",
    });
    if !imported.collection.description.is_empty() {
        info["description"] = json!(imported.collection.description);
    }
    root.insert("info".into(), info);
    if !servers.is_empty() {
        let servers: Vec<Value> = servers
            .into_iter()
            .map(|url| json!({ "url": url }))
            .collect();
        root.insert("servers".into(), Value::Array(servers));
    }
    root.insert("paths".into(), Value::Object(paths));
    if !schemes.schemes.is_empty() {
        root.insert(
            "components".into(),
            json!({ "securitySchemes": Value::Object(schemes.schemes) }),
        );
    }
    serde_json::to_string_pretty(&Value::Object(root)).expect("plain data always serializes")
}

// ── URLs ──────────────────────────────────────────────────────────────────────

/// `origin`, path with OpenAPI `{param}` placeholders, and the placeholder
/// names in order.
fn split_url(url: &str) -> (Option<String>, String, Vec<String>) {
    let trimmed = url.trim();
    let (origin, rest) = if trimmed.starts_with("{{")
        && let Some(end) = trimmed.find("}}")
    {
        let after = end + 2;
        let origin = trimmed[..after].to_owned();
        let rest = if trimmed[after..].starts_with('/') {
            &trimmed[after..]
        } else if trimmed[after..].is_empty() {
            ""
        } else {
            return (Some(origin), format!("/{}", &trimmed[after..]), Vec::new());
        };
        (Some(origin), rest)
    } else if let Some(scheme_end) = trimmed.find("://") {
        let authority_start = scheme_end + 3;
        let authority_end = trimmed[authority_start..]
            .find(['/', '?', '#'])
            .map_or(trimmed.len(), |offset| authority_start + offset);
        let origin = trimmed[..authority_end].to_owned();
        (Some(origin), &trimmed[authority_end..])
    } else {
        (None, trimmed)
    };
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let rest = if rest.is_empty() {
        "/"
    } else if !rest.starts_with('/') {
        return (
            origin,
            format!("/{}", rest.replace(' ', "%20")),
            extract_path_params(&format!("/{rest}")),
        );
    } else {
        rest
    };
    let mut path = String::with_capacity(rest.len());
    let segments: Vec<String> = rest
        .split('/')
        .map(|segment| {
            if let Some(name) = segment.strip_prefix(':')
                && !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return format!("{{{name}}}");
            }
            normalize_braces(segment)
        })
        .collect();
    path.push_str(&segments.join("/"));
    if path.is_empty() {
        path.push('/');
    }
    let params = extract_path_params(&path);
    (origin, path, params)
}

/// `{{name}}` in a path is a Rustman variable standing where OpenAPI has a
/// path parameter.
fn normalize_braces(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    let mut rest = segment;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("}}") {
            out.push('{');
            out.push_str(&rest[start + 2..start + 2 + end]);
            out.push('}');
            rest = &rest[start + 2 + end + 2..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn extract_path_params(path: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = path;
    while let Some(start) = rest.find('{') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            break;
        };
        let name = after[..end].trim();
        if !name.is_empty() && !names.iter().any(|existing| existing == name) {
            names.push(name.to_owned());
        }
        rest = &after[end + 1..];
    }
    names
}

// ── Bodies ────────────────────────────────────────────────────────────────────

fn export_body(req: &SavedRequest) -> Option<Value> {
    match req.body_type {
        BodyType::None => None,
        BodyType::Json => {
            let example = serde_json::from_str::<Value>(&req.body).unwrap_or(json!(req.body));
            Some(json!({
                "content": {
                    "application/json": {
                        "schema": { "type": "object" },
                        "example": example,
                    }
                }
            }))
        }
        BodyType::Xml => Some(json!({
            "content": {
                "application/xml": {
                    "schema": { "type": "string" },
                    "example": req.body,
                }
            }
        })),
        BodyType::Text => {
            let media = if looks_like_xml(&req.body) {
                "application/xml"
            } else {
                "text/plain"
            };
            Some(json!({
                "content": {
                    media: {
                        "schema": { "type": "string" },
                        "example": req.body,
                    }
                }
            }))
        }
        BodyType::FormData => Some(export_form(req, true)),
        BodyType::FormUrlEncoded => Some(export_form(req, false)),
        BodyType::GraphQL => {
            let example = graphql_body(&req.body, &req.graphql_variables, &req.graphql_operation)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .unwrap_or_else(|| json!({ "query": req.body }));
            Some(json!({
                "content": {
                    "application/json": {
                        "schema": { "type": "object" },
                        "example": example,
                    }
                }
            }))
        }
    }
}

fn export_form(req: &SavedRequest, multipart: bool) -> Value {
    let media = if multipart {
        "multipart/form-data"
    } else {
        "application/x-www-form-urlencoded"
    };
    let mut properties = Map::new();
    let mut example = Map::new();
    for field in &req.form_data_fields {
        if field.key.trim().is_empty() {
            continue;
        }
        if multipart && field.field_type == FormFieldType::File {
            properties.insert(
                field.key.clone(),
                json!({ "type": "string", "format": "binary" }),
            );
            example.insert(
                field.key.clone(),
                json!(field.file_name.clone().unwrap_or_default()),
            );
        } else {
            properties.insert(field.key.clone(), json!({ "type": "string" }));
            example.insert(field.key.clone(), json!(field.value));
        }
    }
    json!({
        "content": {
            media: {
                "schema": { "type": "object", "properties": Value::Object(properties) },
                "example": Value::Object(example),
            }
        }
    })
}

fn looks_like_xml(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("<?xml") || trimmed.starts_with('<')
}

// ── Auth ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum Scheme {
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
        scopes: Vec<String>,
    },
}

impl Scheme {
    fn value(&self) -> Value {
        match self {
            Self::Basic => json!({ "type": "http", "scheme": "basic" }),
            Self::Bearer => json!({ "type": "http", "scheme": "bearer" }),
            Self::ApiKey { name, location } => json!({
                "type": "apiKey",
                "in": match location {
                    ApiKeyLocation::Header => "header",
                    ApiKeyLocation::Query => "query",
                },
                "name": name,
            }),
            Self::OAuth2 {
                grant,
                authorization_url,
                access_token_url,
                refresh_token_url,
                scopes,
            } => {
                let scopes: Map<String, Value> = scopes
                    .iter()
                    .map(|scope| (scope.clone(), json!("")))
                    .collect();
                let mut flow = Map::new();
                if !access_token_url.is_empty() {
                    flow.insert("tokenUrl".into(), json!(access_token_url));
                } else {
                    flow.insert("tokenUrl".into(), json!("https://example.com/oauth/token"));
                }
                if *grant == OAuth2Grant::AuthorizationCode {
                    flow.insert(
                        "authorizationUrl".into(),
                        json!(if authorization_url.is_empty() {
                            "https://example.com/oauth/authorize"
                        } else {
                            authorization_url.as_str()
                        }),
                    );
                }
                if !refresh_token_url.is_empty() {
                    flow.insert("refreshUrl".into(), json!(refresh_token_url));
                }
                flow.insert("scopes".into(), Value::Object(scopes));
                let key = match grant {
                    OAuth2Grant::ClientCredentials => "clientCredentials",
                    OAuth2Grant::Password => "password",
                    OAuth2Grant::AuthorizationCode => "authorizationCode",
                };
                let mut flows = Map::new();
                flows.insert(key.into(), Value::Object(flow));
                json!({ "type": "oauth2", "flows": Value::Object(flows) })
            }
        }
    }

    fn scopes(&self) -> Vec<String> {
        match self {
            Self::OAuth2 { scopes, .. } => scopes.clone(),
            _ => Vec::new(),
        }
    }
}

#[derive(Default)]
struct SecuritySchemes {
    schemes: Map<String, Value>,
    by_value: HashMap<String, String>,
}

impl SecuritySchemes {
    fn reference(&mut self, scheme: &Scheme) -> Value {
        let value = scheme.value();
        let key = value.to_string();
        let name = if let Some(name) = self.by_value.get(&key) {
            name.clone()
        } else {
            let base = match scheme {
                Scheme::Basic => "basicAuth",
                Scheme::Bearer => "bearerAuth",
                Scheme::ApiKey { .. } => "apiKeyAuth",
                Scheme::OAuth2 { .. } => "oauth2Auth",
            };
            let mut name = base.to_owned();
            let mut suffix = 2;
            while self.schemes.contains_key(&name) {
                name = format!("{base}{suffix}");
                suffix += 1;
            }
            self.schemes.insert(name.clone(), value);
            self.by_value.insert(key, name.clone());
            name
        };
        json!([{ name: scheme.scopes() }])
    }
}

fn request_scheme(
    request: &SavedRequest,
    imported: &ImportedCollection,
    collection_auth: Option<&Scheme>,
) -> Option<Scheme> {
    match request.auth_type {
        AuthType::Basic => Some(Scheme::Basic),
        AuthType::Bearer => Some(Scheme::Bearer),
        AuthType::ApiKey => Some(Scheme::ApiKey {
            name: request.api_key_name.clone(),
            location: request.api_key_location,
        }),
        AuthType::OAuth2 => Some(Scheme::OAuth2 {
            grant: request.oauth2_grant,
            authorization_url: request.oauth2_authorization_url.clone(),
            access_token_url: request.oauth2_access_token_url.clone(),
            refresh_token_url: request.oauth2_refresh_token_url.clone(),
            scopes: request
                .oauth2_scope
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
        }),
        AuthType::Inherit => {
            for auth in imported.folder_auth_chain(request) {
                if let Some(scheme) = auth_settings_scheme(&auth) {
                    return Some(scheme);
                }
                if auth.active == AuthKind::None {
                    return None;
                }
            }
            collection_auth.cloned()
        }
        AuthType::None
        | AuthType::Cookie
        | AuthType::Wsse
        | AuthType::JwtUser
        | AuthType::AwsV4
        | AuthType::Digest
        | AuthType::Ntlm => None,
    }
}

fn collection_scheme(imported: &ImportedCollection) -> Option<Scheme> {
    let settings = imported.collection.settings.as_deref()?;
    collection_auth_scheme(&settings.auth)
}

fn collection_auth_scheme(auth: &CollectionAuth) -> Option<Scheme> {
    match auth.auth_type {
        AuthType::Basic => Some(Scheme::Basic),
        AuthType::Bearer => Some(Scheme::Bearer),
        AuthType::ApiKey => Some(Scheme::ApiKey {
            name: auth.api_key_name.clone(),
            location: auth.api_key_location,
        }),
        AuthType::OAuth2 => Some(Scheme::OAuth2 {
            grant: auth.oauth2_grant,
            authorization_url: auth.oauth2_authorization_url.clone(),
            access_token_url: auth.oauth2_access_token_url.clone(),
            refresh_token_url: auth.oauth2_refresh_token_url.clone(),
            scopes: auth
                .oauth2_scope
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
        }),
        AuthType::None
        | AuthType::Inherit
        | AuthType::Cookie
        | AuthType::Wsse
        | AuthType::JwtUser
        | AuthType::AwsV4
        | AuthType::Digest
        | AuthType::Ntlm => None,
    }
}

fn auth_settings_scheme(auth: &AuthSettings) -> Option<Scheme> {
    match auth.active {
        AuthKind::Basic => Some(Scheme::Basic),
        AuthKind::Bearer => Some(Scheme::Bearer),
        AuthKind::ApiKey => Some(Scheme::ApiKey {
            name: auth.api_key.name.clone(),
            location: auth.api_key.location,
        }),
        AuthKind::OAuth2 => Some(Scheme::OAuth2 {
            grant: auth.oauth2.grant,
            authorization_url: auth.oauth2.authorization_url.clone(),
            access_token_url: auth.oauth2.access_token_url.clone(),
            refresh_token_url: auth.oauth2.refresh_token_url.clone(),
            scopes: auth
                .oauth2
                .scope
                .split_whitespace()
                .map(str::to_owned)
                .collect(),
        }),
        AuthKind::None | AuthKind::Inherit | AuthKind::Cookie | AuthKind::Wsse | AuthKind::Jwt => {
            None
        }
        AuthKind::AwsV4 | AuthKind::Digest | AuthKind::Ntlm => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::swagger;

    fn fixture_collection() -> ImportedCollection {
        swagger::import(include_str!("../../tests/fixtures/openapi-security.json"))
            .unwrap()
            .collections
            .into_iter()
            .next()
            .unwrap()
    }

    fn find<'a>(ic: &'a ImportedCollection, name: &str) -> &'a SavedRequest {
        ic.requests
            .iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    }

    #[test]
    fn fixture_exports_as_openapi_and_imports_back_with_auth() {
        let imported = fixture_collection();
        let text = export(&imported, ExportOptions::default());
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["openapi"], "3.0.3");
        assert_eq!(v["info"]["title"], "Secure Store");
        assert_eq!(v["servers"][0]["url"], "{{baseUrl}}");
        assert!(v["paths"]["/products"]["get"].is_object());
        assert!(
            v["paths"]["/products"]["post"]["requestBody"]["content"]["application/json"]
                .is_object()
        );
        assert!(
            v["paths"]["/products/{id}"]["get"]["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["name"] == "id" && p["in"] == "path")
        );
        assert_eq!(
            v["paths"]["/products"]["get"]["security"],
            json!([{"bearerAuth": []}])
        );
        assert!(v["paths"]["/public"]["get"].get("security").is_none());
        assert!(v["components"]["securitySchemes"]["oauth2Auth"].is_object());
        assert!(!text.contains("super-secret"));
        assert!(!text.contains("demo-pass"));

        let back = swagger::import(&text).unwrap();
        assert!(back.warnings.is_empty(), "{:?}", back.warnings);
        let ic = &back.collections[0];
        assert_eq!(ic.collection.name, "Secure Store");
        let list = find(ic, "List products");
        assert_eq!(list.auth_type, AuthType::Bearer);
        assert_eq!(list.url, "{{baseUrl}}/products");
        let create = find(ic, "Create product");
        assert_eq!(create.auth_type, AuthType::Basic);
        assert_eq!(create.body_type, BodyType::Json);
        let get = find(ic, "Get product");
        assert_eq!(get.auth_type, AuthType::ApiKey);
        assert_eq!(
            (get.api_key_name.as_str(), get.api_key_location),
            ("api_key", ApiKeyLocation::Query)
        );
        assert!(get.url.ends_with("/products/{{id}}"), "{}", get.url);
        let delete = find(ic, "Delete product");
        assert_eq!(delete.auth_type, AuthType::ApiKey);
        assert_eq!(
            (delete.api_key_name.as_str(), delete.api_key_location),
            ("X-API-Key", ApiKeyLocation::Header)
        );
        let reports = find(ic, "Reports");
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
        assert_eq!(find(ic, "Public").auth_type, AuthType::None);
    }

    #[test]
    fn sample_collection_exports_servers_paths_and_bodies() {
        let collection = rustman_testkit::sample_collection();
        let text = export(&collection, ExportOptions::default());
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["servers"][0]["url"], "{{base_url}}");
        let paths = v["paths"].as_object().unwrap();
        assert!(paths.contains_key("/products"));
        assert!(paths.contains_key("/products/42"));
        assert!(paths.contains_key("/products/1/image"));
        assert!(paths.contains_key("/products/1/description"));
        assert!(paths.contains_key("/products/42"));
        assert!(
            paths["/products"]["post"]["requestBody"]["content"]["application/json"].is_object()
        );
        assert!(
            paths["/products/1/image"]["patch"]["requestBody"]["content"]["multipart/form-data"]
                .is_object()
        );
        assert!(
            paths["/products/42"]["patch"]["requestBody"]["content"]["application/json"]
                .is_object()
        );
        assert_eq!(
            paths["/products/1/description"]["put"]["security"],
            json!([{"bearerAuth": []}])
        );
        // The GraphQL request uses JWT auth, which has no OpenAPI scheme.
        assert!(paths["/products/42"]["patch"].get("security").is_none());
        assert!(v["components"]["securitySchemes"].is_object());
    }

    #[test]
    fn urls_with_colon_parameters_export_as_openapi_path_parameters() {
        let mut collection = rustman_testkit::second_collection();
        let req = &mut collection.requests[0];
        req.method = rustman_core::domain::request::HttpMethod::Get;
        req.url = "https://api.example.com/items/:item_id".into();
        req.params = Vec::new();
        let text = export(&collection, ExportOptions::default());
        let v: Value = serde_json::from_str(&text).unwrap();
        let params = v["paths"]["/items/{item_id}"]["get"]["parameters"]
            .as_array()
            .unwrap();
        assert_eq!(params.len(), 1);
        assert_eq!(params[0]["name"], "item_id");
        assert_eq!(params[0]["in"], "path");
    }
}
