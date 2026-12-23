//! Insomnia v4 export files (`{"_type": "export", "resources": [...]}`):
//! import workspaces as collections, request groups as folders, requests,
//! environments and the auth/body settings Rustman can represent.

use serde_json::Value;

use rustman_core::domain::{
    collection::{Collection, SavedRequest},
    environment::{AppEnvironment, EnvVariable},
    group::{ImportedCollection, ImportedGroup},
    request::{
        ApiKeyLocation, AuthType, BodyType, FormField, FormFieldType, HttpMethod, OAuth2Grant,
        TokenPlacement, reconcile_url_params,
    },
};
use rustman_core::text::is_json_document;

use super::common::{env_var, form_text, key_value, value_text};
use super::{ImportOutcome, yaml};

/// Folders deeper than this are dropped instead of recursing without bound.
const MAX_FOLDER_DEPTH: usize = 64;

/// An Insomnia v4 (or v5 YAML) export as collections.
pub fn import(input: &str) -> Result<ImportOutcome, String> {
    let value = parse(input)?;
    let resources = value
        .get("resources")
        .and_then(Value::as_array)
        .ok_or("not an Insomnia export (missing 'resources')")?;
    let objects: Vec<&Value> = resources.iter().filter(|r| r.is_object()).collect();
    let workspaces: Vec<&Value> = objects
        .iter()
        .copied()
        .filter(|r| kind(r) == Some("workspace"))
        .collect();
    let mut outcome = ImportOutcome::default();
    if workspaces.is_empty() {
        let collection = Collection::new("Imported Insomnia".to_owned());
        let (requests, groups) =
            children_of(&objects, "", &collection.id, None, 0, &mut outcome.warnings);
        outcome.collections.push(ImportedCollection {
            collection,
            requests,
            groups,
        });
        return Ok(outcome);
    }
    for workspace in workspaces {
        let id = workspace
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let name = workspace
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("Imported Insomnia")
            .to_owned();
        let mut collection = Collection::new(name);
        workspace
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .clone_into(&mut collection.description);
        let base_vars: Vec<EnvVariable> = objects
            .iter()
            .copied()
            .filter(|r| {
                kind(r) == Some("environment")
                    && r.get("parentId").and_then(Value::as_str) == Some(id)
                    && r.get("name").and_then(Value::as_str) == Some("Base Environment")
            })
            .flat_map(|r| variables_object(r.get("data")))
            .collect();
        collection.variables = base_vars;
        for resource in &objects {
            if kind(resource) != Some("environment")
                || resource.get("parentId").and_then(Value::as_str) != Some(id)
            {
                continue;
            }
            let name = resource.get("name").and_then(Value::as_str).unwrap_or("");
            if name.is_empty() || name == "Base Environment" {
                continue;
            }
            let variables = variables_object(resource.get("data"));
            if variables.is_empty() {
                continue;
            }
            let mut env = AppEnvironment::new(uuid::Uuid::new_v4().to_string(), name.to_owned());
            env.variables = variables;
            env.color = resource
                .get("color")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .map(str::to_owned);
            outcome.environments.push(env);
        }
        let (requests, groups) =
            children_of(&objects, id, &collection.id, None, 0, &mut outcome.warnings);
        outcome.collections.push(ImportedCollection {
            collection,
            requests,
            groups,
        });
    }
    Ok(outcome)
}

fn parse(input: &str) -> Result<Value, String> {
    match serde_json::from_str(input) {
        Ok(value) => Ok(value),
        Err(e) if input.trim_start().starts_with(['{', '[']) => Err(format!("Not valid JSON: {e}")),
        Err(_) => yaml::to_json(input).map_err(|e| format!("Not JSON or YAML: {e}")),
    }
}

fn kind(value: &Value) -> Option<&str> {
    value.get("_type").and_then(Value::as_str)
}

fn sort_key(value: &Value) -> f64 {
    value
        .get("metaSortKey")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}

fn variables_object(data: Option<&Value>) -> Vec<EnvVariable> {
    let Some(map) = data.and_then(Value::as_object) else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(key, value)| {
            // Insomnia stores a disabled variable as an object with a
            // `disabled` flag; plain values are stringified.
            if let Some(obj) = value.as_object()
                && obj.get("disabled").and_then(Value::as_bool) == Some(true)
            {
                let text = obj.get("value").and_then(value_text).unwrap_or_default();
                return (!key.is_empty()).then(|| env_var(key, &text, false, ""));
            }
            let text = value_text(value)?;
            (!key.is_empty()).then(|| env_var(key, &text, true, ""))
        })
        .collect()
}

fn children_of(
    resources: &[&Value],
    parent_id: &str,
    collection_id: &str,
    group_id: Option<&str>,
    depth: usize,
    warnings: &mut Vec<String>,
) -> (Vec<SavedRequest>, Vec<ImportedGroup>) {
    let mut children: Vec<&Value> = resources
        .iter()
        .copied()
        .filter(|r| r.get("parentId").and_then(Value::as_str) == Some(parent_id))
        .collect();
    children.sort_by(|a, b| {
        sort_key(a)
            .partial_cmp(&sort_key(b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut requests = Vec::new();
    let mut groups = Vec::new();
    for (index, resource) in children.iter().enumerate() {
        match kind(resource) {
            Some("request") => {
                if let Some(req) = request_from(resource, collection_id, group_id, index, warnings)
                {
                    requests.push(req);
                }
            }
            Some("request_group") => {
                if depth >= MAX_FOLDER_DEPTH {
                    warnings.push(format!(
                        "folders nested more than {MAX_FOLDER_DEPTH} levels deep were skipped"
                    ));
                    continue;
                }
                let id = resource
                    .get("_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let name = resource
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Folder")
                    .to_owned();
                let description = resource
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let (child_requests, child_groups) = children_of(
                    resources,
                    &id,
                    collection_id,
                    Some(&id),
                    depth + 1,
                    warnings,
                );
                let requests = child_requests
                    .into_iter()
                    .map(|mut req| {
                        req.group_id = Some(id.clone());
                        req
                    })
                    .collect();
                let group = ImportedGroup {
                    id: id.clone(),
                    parent_id: group_id.unwrap_or(collection_id).to_owned(),
                    parent_is_collection: group_id.is_none(),
                    name,
                    description,
                    sort_order: i64::try_from(index).unwrap_or(i64::MAX),
                    requests,
                    groups: child_groups,
                    variables: variables_object(resource.get("environment")),
                    auth: None,
                    tags: Vec::new(),
                    scripts: Default::default(),
                };
                groups.push(group);
            }
            _ => {}
        }
    }
    (requests, groups)
}

fn request_from(
    resource: &Value,
    collection_id: &str,
    group_id: Option<&str>,
    sort_order: usize,
    warnings: &mut Vec<String>,
) -> Option<SavedRequest> {
    let name = resource
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Untitled")
        .to_owned();
    let raw_method = resource
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET");
    let method: HttpMethod = raw_method.parse().unwrap_or_else(|_| {
        warnings.push(format!(
            "\"{name}\" uses method {raw_method}, which Rustman can't send, so it was imported as GET"
        ));
        HttpMethod::Get
    });
    let mut req = SavedRequest::new_in_group(
        collection_id.to_owned(),
        group_id.map(str::to_owned),
        name.clone(),
        i64::try_from(sort_order).unwrap_or(i64::MAX),
    );
    resource
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .clone_into(&mut req.description);
    req.method = method;
    let params: Vec<_> = resource
        .get("parameters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|param| {
            let key = param.get("name").and_then(Value::as_str)?;
            if key.is_empty() {
                return None;
            }
            let value = param.get("value").and_then(value_text).unwrap_or_default();
            let enabled = !param
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(key_value(key, &value, enabled))
        })
        .collect();
    let raw_url = resource.get("url").and_then(Value::as_str).unwrap_or("");
    let (url, mut merged) = reconcile_url_params(raw_url, &params);
    // `reconcile_url_params` keeps the URL's query rows enabled; disabled
    // extra rows from Insomnia come along untouched.
    merged.retain(|row| !row.is_blank());
    req.url = url;
    req.params = merged;
    req.headers = resource
        .get("headers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|header| {
            let key = header.get("name").and_then(Value::as_str)?.trim();
            if key.is_empty() {
                return None;
            }
            let value = header.get("value").and_then(Value::as_str).unwrap_or("");
            let enabled = !header
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(key_value(key, value, enabled))
        })
        .collect();
    apply_body(&mut req, resource.get("body"));
    apply_auth(&mut req, resource.get("authentication"), &name, warnings);
    Some(req)
}

fn apply_body(req: &mut SavedRequest, body: Option<&Value>) {
    let Some(body) = body.and_then(Value::as_object) else {
        return;
    };
    let mime = body
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty());
    let params = body.get("params").and_then(Value::as_array);

    if mime == "application/x-www-form-urlencoded" || mime == "multipart/form-data" {
        let multipart = mime == "multipart/form-data";
        let fields: Vec<FormField> = params
            .into_iter()
            .flatten()
            .filter_map(|param| {
                let key = param.get("name").and_then(Value::as_str)?;
                if key.is_empty() {
                    return None;
                }
                let value = param.get("value").and_then(Value::as_str).unwrap_or("");
                let enabled = !param
                    .get("disabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let is_file = multipart
                    && (param.get("type").and_then(Value::as_str) == Some("file")
                        || param.get("fileName").and_then(Value::as_str).is_some());
                if is_file {
                    let mut field = form_text(key, "", enabled);
                    field.field_type = FormFieldType::File;
                    field.file_name = param
                        .get("fileName")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned);
                    field.mime_type = param
                        .get("contentType")
                        .and_then(Value::as_str)
                        .filter(|mime| !mime.is_empty())
                        .map(str::to_owned);
                    Some(field)
                } else {
                    Some(form_text(key, value, enabled))
                }
            })
            .collect();
        if !fields.is_empty() {
            req.body_type = if multipart {
                BodyType::FormData
            } else {
                BodyType::FormUrlEncoded
            };
            req.form_data_fields = fields;
            return;
        }
    }

    let Some(text) = text else {
        return;
    };
    text.clone_into(&mut req.body);
    req.body_type = if mime.contains("graphql") {
        BodyType::GraphQL
    } else if mime.contains("xml") {
        BodyType::Xml
    } else if mime.contains("json") || (mime.is_empty() && is_json_document(text)) {
        BodyType::Json
    } else if mime.is_empty() && looks_like_xml(text) {
        BodyType::Xml
    } else {
        BodyType::Text
    };
}

fn looks_like_xml(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("<?xml") || trimmed.starts_with('<')
}

fn apply_auth(
    req: &mut SavedRequest,
    auth: Option<&Value>,
    name: &str,
    warnings: &mut Vec<String>,
) {
    let Some(auth) = auth.and_then(Value::as_object) else {
        return;
    };
    if auth.get("disabled").and_then(Value::as_bool) == Some(true) {
        return;
    }
    let kind = auth
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let text = |key: &str| auth.get(key).and_then(value_text).unwrap_or_default();
    match kind.as_str() {
        "" | "none" => {}
        "bearer" => {
            req.auth_type = AuthType::Bearer;
            req.bearer_token = text("token");
            let prefix = text("prefix");
            if !prefix.is_empty() && !prefix.eq_ignore_ascii_case("bearer") {
                warnings.push(format!(
                    "\"{name}\" uses a bearer prefix \"{prefix}\"; Rustman sends Bearer"
                ));
            }
        }
        "basic" => {
            req.auth_type = AuthType::Basic;
            req.basic_user = text("username");
            req.basic_pass = text("password");
        }
        "apikey" => {
            req.auth_type = AuthType::ApiKey;
            req.api_key_name = text("key");
            req.api_key_value = text("value");
            let location = text("in");
            req.api_key_location = if location.eq_ignore_ascii_case("query") {
                ApiKeyLocation::Query
            } else {
                ApiKeyLocation::Header
            };
        }
        "oauth2" => {
            req.auth_type = AuthType::OAuth2;
            let grant = text("grantType");
            req.oauth2_grant = match grant.as_str() {
                "client_credentials" | "clientCredentials" => OAuth2Grant::ClientCredentials,
                "password" | "password_credentials" => OAuth2Grant::Password,
                "authorization_code" | "authorizationCode" | "implicit" => {
                    if grant == "implicit" {
                        warnings.push(format!(
                            "\"{name}\" uses the implicit OAuth 2.0 grant, imported as Authorization Code"
                        ));
                    }
                    OAuth2Grant::AuthorizationCode
                }
                "" => OAuth2Grant::ClientCredentials,
                _ => {
                    warnings.push(format!(
                        "\"{name}\" uses OAuth 2.0 grant \"{grant}\", imported as Client Credentials"
                    ));
                    OAuth2Grant::ClientCredentials
                }
            };
            req.oauth2_authorization_url = text("authorizationUrl");
            req.oauth2_access_token_url = text("accessTokenUrl");
            req.oauth2_refresh_token_url = text("refreshTokenUrl");
            req.oauth2_client_id = text("clientId");
            req.oauth2_client_secret = text("clientSecret");
            req.oauth2_scope = text("scope");
            req.oauth2_username = text("username");
            req.oauth2_password = text("password");
            req.oauth2_redirect_uri = text("redirectUrl");
            let prefix = text("tokenPrefix");
            if !prefix.is_empty() {
                req.oauth2_token_prefix = prefix;
            }
            req.oauth2_token_placement = TokenPlacement::Header;
        }
        other => warnings.push(format!(
            "\"{name}\" uses {other} auth, which Rustman doesn't import yet, so it was imported without auth"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_workspace_imports_as_a_collection_with_environments_and_folders() {
        let outcome = import(include_str!("../../tests/fixtures/insomnia-v4.json")).unwrap();
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert_eq!(outcome.collections.len(), 1);
        let ic = &outcome.collections[0];
        assert_eq!(ic.collection.name, "Storefront");
        assert_eq!(
            ic.collection
                .variables
                .iter()
                .map(|v| (v.key.as_str(), v.value.as_str(), v.enabled))
                .collect::<Vec<_>>(),
            [
                ("base_url", "https://api.example.com", true),
                ("api_version", "v1", true),
                ("legacy", "old", false),
            ]
        );
        let [env] = outcome.environments.as_slice() else {
            panic!(
                "expected the Development environment: {:?}",
                outcome.environments
            );
        };
        assert_eq!(env.name, "Development");
        assert_eq!(env.color.as_deref(), Some("#7dd3fc"));
        assert_eq!(env.get("token"), Some("dev-token"));

        assert_eq!(ic.requests.len(), 1);
        assert_eq!(ic.requests[0].name, "Update product");
        assert_eq!(ic.requests[0].method, HttpMethod::Put);
        assert_eq!(ic.requests[0].auth_type, AuthType::Basic);
        assert_eq!(ic.requests[0].basic_pass, "demo-pass");
        assert_eq!(ic.requests[0].body_type, BodyType::FormUrlEncoded);

        let folder = &ic.groups[0];
        assert_eq!(folder.name, "Products");
        assert_eq!(
            folder
                .variables
                .iter()
                .map(|v| (v.key.as_str(), v.value.as_str()))
                .collect::<Vec<_>>(),
            [("page_size", "20")]
        );
        assert_eq!(folder.requests.len(), 2);
        let list = &folder.requests[0];
        assert_eq!(list.name, "List products");
        assert_eq!(list.method, HttpMethod::Get);
        assert_eq!(list.url, "{{ _.base_url }}/products?page=1&sort=name");
        assert_eq!(
            list.params
                .iter()
                .map(|p| (p.key.as_str(), p.value.as_str(), p.enabled))
                .collect::<Vec<_>>(),
            [
                ("page", "1", true),
                ("sort", "name", true),
                ("draft", "true", false)
            ]
        );
        assert_eq!(
            list.headers
                .iter()
                .map(|h| (h.key.as_str(), h.value.as_str(), h.enabled))
                .collect::<Vec<_>>(),
            [
                ("Accept", "application/json", true),
                ("X-Debug", "1", false),
            ]
        );
        assert_eq!(list.auth_type, AuthType::Bearer);
        assert_eq!(list.bearer_token, "{{ _.token }}");

        let create = &folder.requests[1];
        assert_eq!(create.auth_type, AuthType::ApiKey);
        assert_eq!(create.api_key_name, "X-Api-Key");
        assert_eq!(create.api_key_location, ApiKeyLocation::Header);
        assert_eq!(create.body_type, BodyType::Json);
    }
}
