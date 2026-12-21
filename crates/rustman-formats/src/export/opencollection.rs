//! Collections as bundled `OpenCollection` YAML, which Bruno and other
//! `OpenCollection` clients can open.

use serde_json::{Map, Value, json};

use rustman_core::domain::{
    collection::{CollectionAuth, SavedRequest, ScriptFlow},
    environment::EnvVariable,
    group::{ImportedCollection, ImportedGroup},
    request::{
        ApiKeyLocation, AuthType, BodyType, FormField, FormFieldType, OAuth2Grant, TokenPlacement,
        reconcile_url_params,
    },
};

use crate::import::ExportOptions;

/// `imported` as an `OpenCollection` 1.0.0 YAML file. Credentials are left
/// out unless `options.include_secrets` is on.
///
/// Lossy where `OpenCollection` has no place for a feature: GraphQL requests
/// use `OpenCollection`'s `graphql` item, Cookie and JWT auth are written as
/// no auth (a Cookie auth's header is kept in `http.headers`), folder-level
/// headers, response assertions and examples, OAuth 2.0 token prefixes and
/// request settings beyond URL encoding, timeout and redirects are not
/// written, and secret variables are written as `OpenCollection` secret
/// variables without their value. Folder scripts are written to `request.scripts`
/// and a non-default collection script flow to `extensions.bruno.scripts.flow`.
pub fn export(imported: &ImportedCollection, options: ExportOptions) -> String {
    let imported = options.apply(imported);
    let mut root = Map::new();
    root.insert("opencollection".into(), json!("1.0.0"));
    let mut info = Map::new();
    info.insert("name".into(), json!(imported.collection.name));
    root.insert("info".into(), Value::Object(info));
    if !imported.collection.description.is_empty() {
        root.insert("description".into(), json!(imported.collection.description));
    }
    let collection_auth = imported
        .collection
        .settings
        .as_deref()
        .is_some_and(|settings| export_collection_auth(&settings.auth).is_some());
    let items = export_items(&imported.groups, &imported.requests, collection_auth);
    if !items.is_empty() {
        root.insert("items".into(), Value::Array(items));
    }
    if let Some(request) = export_collection_defaults(&imported) {
        root.insert("request".into(), request);
    }
    let mut extensions = Map::new();
    if !imported.collection.tags.is_empty() {
        extensions.insert("x-rustman-tags".into(), json!(imported.collection.tags));
    }
    let flow = imported
        .collection
        .settings
        .as_deref()
        .map_or(ScriptFlow::default(), |settings| settings.script_flow);
    if flow != ScriptFlow::default() {
        extensions.insert(
            "bruno".into(),
            json!({ "scripts": { "flow": flow.as_str() } }),
        );
    }
    if !extensions.is_empty() {
        root.insert("extensions".into(), Value::Object(extensions));
    }
    serde_yaml::to_string(&Value::Object(root)).expect("plain data always serializes as YAML")
}

fn export_collection_defaults(imported: &ImportedCollection) -> Option<Value> {
    let settings = imported.collection.settings.as_deref();
    let mut request = Map::new();
    if let Some(settings) = settings
        && !settings.headers.is_empty()
    {
        request.insert(
            "headers".into(),
            Value::Array(export_headers(&settings.headers)),
        );
    }
    if let Some(settings) = settings
        && let Some(auth) = export_collection_auth(&settings.auth)
    {
        request.insert("auth".into(), auth);
    }
    if !imported.collection.variables.is_empty() {
        request.insert(
            "variables".into(),
            Value::Array(export_variables(&imported.collection.variables)),
        );
    }
    if let Some(settings) = settings {
        let scripts = export_scripts(
            &settings.scripts.pre_request,
            &settings.scripts.post_response,
            &settings.tests,
        );
        if !scripts.is_empty() {
            request.insert("scripts".into(), Value::Array(scripts));
        }
    }
    (!request.is_empty()).then_some(Value::Object(request))
}

fn export_scripts(pre_request: &str, post_response: &str, tests: &str) -> Vec<Value> {
    let mut scripts = Vec::new();
    if !pre_request.trim().is_empty() {
        scripts.push(json!({ "type": "before-request", "code": pre_request }));
    }
    if !post_response.trim().is_empty() {
        scripts.push(json!({ "type": "after-response", "code": post_response }));
    }
    if !tests.trim().is_empty() {
        scripts.push(json!({ "type": "tests", "code": tests }));
    }
    scripts
}

fn export_items(
    groups: &[ImportedGroup],
    requests: &[SavedRequest],
    inherited_auth: bool,
) -> Vec<Value> {
    let mut items = Vec::new();
    let mut seq = 1_i64;
    for group in groups {
        items.push(export_group(group, seq, inherited_auth));
        seq += 1;
    }
    for request in requests {
        items.push(export_request(request, seq, inherited_auth));
        seq += 1;
    }
    items
}

fn export_group(group: &ImportedGroup, seq: i64, inherited_auth: bool) -> Value {
    let mut info = Map::new();
    info.insert("name".into(), json!(group.name));
    info.insert("type".into(), json!("folder"));
    info.insert("seq".into(), json!(seq));
    if !group.tags.is_empty() {
        info.insert("tags".into(), json!(group.tags));
    }
    let mut item = Map::new();
    item.insert("info".into(), Value::Object(info));
    if !group.description.is_empty() {
        item.insert("description".into(), json!(group.description));
    }
    let mut request = Map::new();
    let (folder_auth, child_inherits) = match group.auth.as_ref() {
        Some(auth) if auth.auth_type == AuthType::Inherit => (None, inherited_auth),
        Some(auth) => match export_collection_auth(auth) {
            Some(value) => (Some(value), true),
            None => (inherited_auth.then(|| json!("none")), false),
        },
        None => (None, inherited_auth),
    };
    if let Some(auth) = folder_auth {
        request.insert("auth".into(), auth);
    }
    if !group.variables.is_empty() {
        request.insert(
            "variables".into(),
            Value::Array(export_variables(&group.variables)),
        );
    }
    let scripts = export_scripts(
        &group.scripts.pre_request,
        &group.scripts.post_response,
        &group.scripts.test,
    );
    if !scripts.is_empty() {
        request.insert("scripts".into(), Value::Array(scripts));
    }
    if !request.is_empty() {
        item.insert("request".into(), Value::Object(request));
    }
    item.insert(
        "items".into(),
        Value::Array(export_items(&group.groups, &group.requests, child_inherits)),
    );
    Value::Object(item)
}

fn export_request(req: &SavedRequest, seq: i64, inherited_auth: bool) -> Value {
    if req.body_type == BodyType::GraphQL {
        return export_graphql_request(req, seq, inherited_auth);
    }
    let mut info = Map::new();
    info.insert("name".into(), json!(req.name));
    info.insert("type".into(), json!("http"));
    info.insert("seq".into(), json!(seq));
    if !req.tags.is_empty() {
        info.insert("tags".into(), json!(req.tags));
    }
    let mut item = Map::new();
    item.insert("info".into(), Value::Object(info));
    if !req.description.is_empty() {
        item.insert("description".into(), json!(req.description));
    }
    item.insert(
        "http".into(),
        Value::Object(export_http_details(req, true, inherited_auth)),
    );
    insert_runtime_settings(&mut item, req);
    Value::Object(item)
}

fn export_graphql_request(req: &SavedRequest, seq: i64, inherited_auth: bool) -> Value {
    let mut info = Map::new();
    info.insert("name".into(), json!(req.name));
    info.insert("type".into(), json!("graphql"));
    info.insert("seq".into(), json!(seq));
    if !req.tags.is_empty() {
        info.insert("tags".into(), json!(req.tags));
    }
    let mut item = Map::new();
    item.insert("info".into(), Value::Object(info));
    let mut details = export_http_details(req, false, inherited_auth);
    let body = json!({
        "query": req.body,
        "variables": req.graphql_variables,
    });
    details.insert("body".into(), body);
    item.insert("graphql".into(), Value::Object(details));
    insert_runtime_settings(&mut item, req);
    Value::Object(item)
}

fn insert_runtime_settings(item: &mut Map<String, Value>, req: &SavedRequest) {
    let mut runtime = Map::new();
    if !req.request_vars.is_empty() {
        runtime.insert(
            "variables".into(),
            Value::Array(export_variables(&req.request_vars)),
        );
    }
    let scripts = export_scripts(
        &req.pre_request_script,
        &req.post_response_script,
        &req.test_script,
    );
    if !scripts.is_empty() {
        runtime.insert("scripts".into(), Value::Array(scripts));
    }
    if !runtime.is_empty() {
        item.insert("runtime".into(), Value::Object(runtime));
    }

    let mut settings = Map::new();
    if let Some(encode) = req.encode_url {
        settings.insert("encodeUrl".into(), json!(encode));
    }
    if let Some(timeout) = req.timeout_ms {
        settings.insert("timeout".into(), json!(timeout));
    }
    if let Some(follow) = req.follow_redirects {
        settings.insert("followRedirects".into(), json!(follow));
    }
    if let Some(max) = req.max_redirects {
        settings.insert("maxRedirects".into(), json!(max));
    }
    if !settings.is_empty() {
        item.insert("settings".into(), Value::Object(settings));
    }
}

fn export_http_details(
    req: &SavedRequest,
    include_body: bool,
    inherited_auth: bool,
) -> Map<String, Value> {
    let (raw, params) = reconcile_url_params(&req.url, &req.params);
    let base = raw
        .split_once('?')
        .map_or(raw.as_str(), |(base, _)| base)
        .to_owned();
    let mut details = Map::new();
    details.insert("method".into(), json!(req.method.as_str()));
    details.insert("url".into(), json!(base));
    let mut headers = export_headers(&req.headers);
    if req.auth_type == AuthType::Cookie && !req.cookie_string.is_empty() {
        let has_cookie = req
            .headers
            .iter()
            .any(|h| h.enabled && h.key.eq_ignore_ascii_case("cookie"));
        if !has_cookie {
            headers.push(json!({
                "name": "Cookie",
                "value": req.cookie_string,
                "disabled": false,
            }));
        }
    }
    if !headers.is_empty() {
        details.insert("headers".into(), Value::Array(headers));
    }
    let params: Vec<Value> = params
        .iter()
        .filter(|p| !p.is_blank())
        .map(|p| {
            let mut row = Map::new();
            row.insert("name".into(), json!(p.key));
            row.insert("value".into(), json!(p.value));
            row.insert("type".into(), json!("query"));
            if !p.enabled {
                row.insert("disabled".into(), json!(true));
            }
            Value::Object(row)
        })
        .collect();
    if !params.is_empty() {
        details.insert("params".into(), Value::Array(params));
    }
    if include_body && let Some(body) = export_body(req) {
        details.insert("body".into(), body);
    }
    if req.auth_type != AuthType::Cookie
        && let Some(auth) = export_request_auth(req, inherited_auth)
    {
        details.insert("auth".into(), auth);
    }
    details
}

fn export_headers(headers: &[rustman_core::domain::request::KeyValue]) -> Vec<Value> {
    headers
        .iter()
        .map(|h| {
            let mut row = Map::new();
            row.insert("name".into(), json!(h.key));
            row.insert("value".into(), json!(h.value));
            if !h.enabled {
                row.insert("disabled".into(), json!(true));
            }
            Value::Object(row)
        })
        .collect()
}

fn export_variables(variables: &[EnvVariable]) -> Vec<Value> {
    variables
        .iter()
        .map(|var| {
            let mut row = Map::new();
            row.insert("name".into(), json!(var.key));
            if var.secret {
                row.insert("secret".into(), json!(true));
                row.insert("type".into(), json!(variable_kind_name(var.kind)));
            } else if var.kind == rustman_core::domain::environment::VariableKind::String {
                row.insert("value".into(), json!(var.value));
            } else {
                row.insert(
                    "value".into(),
                    json!({
                        "type": variable_kind_name(var.kind),
                        "data": var.value,
                    }),
                );
            }
            if !var.description.is_empty() {
                row.insert("description".into(), json!(var.description));
            }
            if !var.enabled {
                row.insert("disabled".into(), json!(true));
            }
            Value::Object(row)
        })
        .collect()
}

fn variable_kind_name(kind: rustman_core::domain::environment::VariableKind) -> &'static str {
    use rustman_core::domain::environment::VariableKind;
    match kind {
        VariableKind::String => "string",
        VariableKind::Number => "number",
        VariableKind::Boolean => "boolean",
        VariableKind::Object => "object",
    }
}

fn export_body(req: &SavedRequest) -> Option<Value> {
    match req.body_type {
        BodyType::None => None,
        BodyType::Json => Some(json!({ "type": "json", "data": req.body })),
        BodyType::Text => {
            let kind = if looks_like_xml(&req.body) {
                "xml"
            } else {
                "text"
            };
            Some(json!({ "type": kind, "data": req.body }))
        }
        BodyType::FormData => {
            let multipart = req
                .form_data_fields
                .iter()
                .any(|f| f.field_type == FormFieldType::File);
            if multipart {
                let data: Vec<Value> = req.form_data_fields.iter().map(export_multipart).collect();
                Some(json!({ "type": "multipart-form", "data": data }))
            } else {
                let data: Vec<Value> = req
                    .form_data_fields
                    .iter()
                    .map(|f| {
                        let mut row = Map::new();
                        row.insert("name".into(), json!(f.key));
                        row.insert("value".into(), json!(f.value));
                        if !f.enabled {
                            row.insert("disabled".into(), json!(true));
                        }
                        Value::Object(row)
                    })
                    .collect();
                Some(json!({ "type": "form-urlencoded", "data": data }))
            }
        }
        // GraphQL requests are `graphql` items, so this is unreachable in
        // practice; keeping a text fallback keeps export total.
        BodyType::GraphQL => Some(json!({ "type": "text", "data": req.body })),
    }
}

fn export_multipart(field: &FormField) -> Value {
    let mut row = Map::new();
    row.insert("name".into(), json!(field.key));
    match field.field_type {
        FormFieldType::Text => {
            row.insert("type".into(), json!("text"));
            row.insert("value".into(), json!(field.value));
        }
        FormFieldType::File => {
            row.insert("type".into(), json!("file"));
            row.insert(
                "value".into(),
                json!(field.file_name.clone().unwrap_or_default()),
            );
        }
    }
    if let Some(mime) = &field.mime_type {
        row.insert("contentType".into(), json!(mime));
    }
    if !field.enabled {
        row.insert("disabled".into(), json!(true));
    }
    Value::Object(row)
}

fn looks_like_xml(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("<?xml") || trimmed.starts_with('<')
}

// ── Auth ──────────────────────────────────────────────────────────────────────

fn export_request_auth(req: &SavedRequest, inherited_auth: bool) -> Option<Value> {
    match req.auth_type {
        AuthType::None => inherited_auth.then(|| json!("none")),
        AuthType::Inherit => Some(json!("inherit")),
        AuthType::Basic => Some(json!({
            "type": "basic",
            "username": req.basic_user,
            "password": req.basic_pass,
        })),
        AuthType::Bearer => Some(json!({
            "type": "bearer",
            "token": req.bearer_token,
        })),
        AuthType::ApiKey => Some(json!({
            "type": "apikey",
            "key": req.api_key_name,
            "value": req.api_key_value,
            "placement": match req.api_key_location {
                ApiKeyLocation::Header => "header",
                ApiKeyLocation::Query => "query",
            },
        })),
        AuthType::Wsse => Some(json!({
            "type": "wsse",
            "username": req.wsse_username,
            "password": req.wsse_password,
        })),
        AuthType::AwsV4 => Some(export_aws_v4(
            &req.aws_access_key_id,
            &req.aws_secret_access_key,
            &req.aws_session_token,
            &req.aws_service,
            &req.aws_region,
            &req.aws_profile_name,
        )),
        AuthType::OAuth2 => Some(export_oauth2(
            req.oauth2_grant,
            &req.oauth2_authorization_url,
            &req.oauth2_access_token_url,
            &req.oauth2_refresh_token_url,
            &req.oauth2_client_id,
            &req.oauth2_client_secret,
            &req.oauth2_scope,
            &req.oauth2_username,
            &req.oauth2_password,
            &req.oauth2_redirect_uri,
            &req.oauth2_token_id,
            req.oauth2_token_placement,
            &req.oauth2_token_prefix,
            &req.oauth2_token_param,
            req.oauth2_auto_fetch,
            req.oauth2_auto_refresh,
            &req.oauth2_extra_params,
        )),
        AuthType::Digest => Some(json!({
            "type": "digest",
            "username": req.digest_username,
            "password": req.digest_password,
        })),
        AuthType::Ntlm => Some(json!({
            "type": "ntlm",
            "username": req.ntlm_username,
            "password": req.ntlm_password,
            "domain": req.ntlm_domain,
        })),
        // Cookie auth travels as a header; JWT user auth has no
        // OpenCollection equivalent.
        AuthType::Cookie | AuthType::JwtUser => None,
    }
}

fn export_collection_auth(auth: &CollectionAuth) -> Option<Value> {
    match auth.auth_type {
        AuthType::None | AuthType::Inherit => None,
        AuthType::Basic => Some(json!({
            "type": "basic",
            "username": auth.basic_user,
            "password": auth.basic_pass,
        })),
        AuthType::Bearer => Some(json!({
            "type": "bearer",
            "token": auth.bearer_token,
        })),
        AuthType::ApiKey => Some(json!({
            "type": "apikey",
            "key": auth.api_key_name,
            "value": auth.api_key_value,
            "placement": match auth.api_key_location {
                ApiKeyLocation::Header => "header",
                ApiKeyLocation::Query => "query",
            },
        })),
        AuthType::Wsse => Some(json!({
            "type": "wsse",
            "username": auth.wsse_username,
            "password": auth.wsse_password,
        })),
        AuthType::Digest => Some(json!({
            "type": "digest",
            "username": auth.digest_username,
            "password": auth.digest_password,
        })),
        AuthType::Ntlm => Some(json!({
            "type": "ntlm",
            "username": auth.ntlm_username,
            "password": auth.ntlm_password,
            "domain": auth.ntlm_domain,
        })),
        AuthType::AwsV4 => Some(export_aws_v4(
            &auth.aws_access_key_id,
            &auth.aws_secret_access_key,
            &auth.aws_session_token,
            &auth.aws_service,
            &auth.aws_region,
            &auth.aws_profile_name,
        )),
        AuthType::OAuth2 => Some(export_oauth2(
            auth.oauth2_grant,
            &auth.oauth2_authorization_url,
            &auth.oauth2_access_token_url,
            &auth.oauth2_refresh_token_url,
            &auth.oauth2_client_id,
            &auth.oauth2_client_secret,
            &auth.oauth2_scope,
            &auth.oauth2_username,
            &auth.oauth2_password,
            &auth.oauth2_redirect_uri,
            &auth.oauth2_token_id,
            auth.oauth2_token_placement,
            &auth.oauth2_token_prefix,
            &auth.oauth2_token_param,
            auth.oauth2_auto_fetch,
            auth.oauth2_auto_refresh,
            &auth.oauth2_extra_params,
        )),
        AuthType::Cookie | AuthType::JwtUser => None,
    }
}

fn export_aws_v4(
    access_key_id: &str,
    secret_access_key: &str,
    session_token: &str,
    service: &str,
    region: &str,
    profile_name: &str,
) -> Value {
    let mut obj = Map::new();
    obj.insert("type".into(), json!("awsv4"));
    for (key, value) in [
        ("accessKeyId", access_key_id),
        ("secretAccessKey", secret_access_key),
        ("sessionToken", session_token),
        ("service", service),
        ("region", region),
        ("profileName", profile_name),
    ] {
        if !value.is_empty() {
            obj.insert(key.into(), json!(value));
        }
    }
    Value::Object(obj)
}

#[allow(clippy::too_many_arguments)]
fn export_oauth2(
    grant: OAuth2Grant,
    authorization_url: &str,
    access_token_url: &str,
    refresh_token_url: &str,
    client_id: &str,
    client_secret: &str,
    scope: &str,
    username: &str,
    password: &str,
    redirect_uri: &str,
    token_id: &str,
    placement: TokenPlacement,
    _token_prefix: &str,
    token_param: &str,
    auto_fetch: bool,
    auto_refresh: bool,
    extra_params: &[rustman_core::domain::request::KeyValue],
) -> Value {
    let flow = match grant {
        OAuth2Grant::ClientCredentials => "client_credentials",
        OAuth2Grant::Password => "resource_owner_password_credentials",
        OAuth2Grant::AuthorizationCode => "authorization_code",
    };
    let mut obj = Map::new();
    obj.insert("type".into(), json!("oauth2"));
    obj.insert("flow".into(), json!(flow));
    if !access_token_url.is_empty() {
        obj.insert("accessTokenUrl".into(), json!(access_token_url));
    }
    if !refresh_token_url.is_empty() {
        obj.insert("refreshTokenUrl".into(), json!(refresh_token_url));
    }
    if !authorization_url.is_empty() {
        obj.insert("authorizationUrl".into(), json!(authorization_url));
    }
    if !redirect_uri.is_empty() {
        obj.insert("callbackUrl".into(), json!(redirect_uri));
    }
    if !client_id.is_empty() || !client_secret.is_empty() {
        obj.insert(
            "credentials".into(),
            json!({ "clientId": client_id, "clientSecret": client_secret }),
        );
    }
    if matches!(grant, OAuth2Grant::Password) && (!username.is_empty() || !password.is_empty()) {
        obj.insert(
            "resourceOwner".into(),
            json!({ "username": username, "password": password }),
        );
    }
    if !scope.is_empty() {
        obj.insert("scope".into(), json!(scope));
    }
    let mut token_config = Map::new();
    if !token_id.is_empty() {
        token_config.insert("id".into(), json!(token_id));
    }
    let placement_value = match placement {
        TokenPlacement::Url => {
            let param = if token_param.is_empty() {
                "access_token"
            } else {
                token_param
            };
            json!({ "query": param })
        }
        TokenPlacement::Header => json!({ "header": "Authorization" }),
    };
    token_config.insert("placement".into(), placement_value);
    obj.insert("tokenConfig".into(), Value::Object(token_config));
    if auto_fetch || auto_refresh {
        obj.insert(
            "settings".into(),
            json!({ "autoFetchToken": auto_fetch, "autoRefreshToken": auto_refresh }),
        );
    }
    if !extra_params.is_empty() {
        let params: Vec<Value> = extra_params
            .iter()
            .filter(|p| p.enabled && !p.key.is_empty())
            .map(|p| json!({ "name": p.key, "value": p.value, "placement": "body" }))
            .collect();
        if !params.is_empty() {
            obj.insert(
                "additionalParameters".into(),
                json!({ "accessTokenRequest": params }),
            );
        }
    }
    Value::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::ExportOptions;

    const WITH_SECRETS: ExportOptions = ExportOptions {
        include_secrets: true,
    };

    fn fixture() -> ImportedCollection {
        let outcome = crate::import::opencollection::import(include_str!(
            "../../tests/fixtures/opencollection-storefront.yml"
        ))
        .unwrap();
        outcome.collections.into_iter().next().unwrap()
    }

    #[test]
    fn export_imports_back_with_its_tree_requests_and_auth() {
        let imported = fixture();
        let text = export(&imported, WITH_SECRETS);
        let outcome = crate::import::opencollection::import(&text).unwrap();
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        let back = &outcome.collections[0];
        assert_eq!(back.collection.name, "OpenCollection Storefront");
        let settings = back.collection.settings.as_deref().unwrap();
        assert_eq!(settings.auth.auth_type, AuthType::Bearer);
        assert_eq!(settings.auth.bearer_token, "{{token}}");
        assert_eq!(settings.headers[0].key, "Accept");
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
        assert_eq!(back.collection.variables[0].key, "page");

        assert_eq!(back.requests.len(), 2);
        let health = back.requests.iter().find(|r| r.name == "Health").unwrap();
        assert_eq!(
            health.auth_type,
            AuthType::None,
            "explicit none survives an inherited-auth collection"
        );
        let search = back.requests.iter().find(|r| r.name == "Search").unwrap();
        assert_eq!(search.body_type, BodyType::GraphQL);
        assert_eq!(search.auth_type, AuthType::Inherit);
        assert!(search.body.contains("search(q: $q)"));
        assert_eq!(search.graphql_variables, r#"{"q": "keyboard"}"#);

        let folder = &back.groups[0];
        assert_eq!(
            (folder.name.as_str(), folder.tags.as_slice()),
            ("Products", &["catalog".to_owned()][..])
        );
        assert_eq!(folder.variables[0].key, "folderVar");
        assert_eq!(folder.scripts.pre_request, "console.log('folder before')");
        assert_eq!(folder.scripts.post_response, "console.log('folder after')");
        assert_eq!(folder.scripts.test, "expect(res.status).to.equal(200)");
        let folder_auth = folder.auth.as_ref().unwrap();
        assert_eq!(
            (
                folder_auth.auth_type.clone(),
                folder_auth.basic_pass.as_str()
            ),
            (AuthType::Basic, "demo-pass")
        );
        assert_eq!(folder.requests.len(), 3);

        let list = &folder.requests[0];
        assert_eq!(list.name, "List products");
        assert_eq!(list.tags, ["products", "read"]);
        assert_eq!(list.url, "https://api.example.com/acme/products?page=2");
        assert_eq!(
            list.params
                .iter()
                .map(|p| (p.key.as_str(), p.value.as_str(), p.enabled))
                .collect::<Vec<_>>(),
            [("page", "2", true), ("sort", "name", false)]
        );
        assert_eq!(list.auth_type, AuthType::ApiKey);
        assert_eq!(list.api_key_value, "{{apiKey}}");
        assert_eq!(
            list.request_vars[0].kind,
            rustman_core::domain::environment::VariableKind::Number
        );
        assert_eq!(list.request_vars[0].value, "42");
        assert_eq!(list.pre_request_script, "console.log('request before')");
        assert_eq!(list.post_response_script, "console.log('request after')");
        assert_eq!(list.test_script, "expect(res.body).to.be.an('array')");
        assert_eq!(list.timeout_ms, Some(5000));
        assert_eq!(list.follow_redirects, Some(false));

        let create = &folder.requests[1];
        assert_eq!(create.auth_type, AuthType::Inherit);
        assert_eq!(create.body_type, BodyType::Json);

        let upload = &folder.requests[2];
        assert_eq!(upload.auth_type, AuthType::OAuth2);
        assert_eq!(upload.oauth2_grant, OAuth2Grant::ClientCredentials);
        assert_eq!(upload.oauth2_client_secret, "super-secret");
        assert_eq!(upload.oauth2_token_placement, TokenPlacement::Url);
        assert_eq!(upload.oauth2_token_param, "access_token");
        assert!(upload.oauth2_auto_fetch);
        assert_eq!(upload.form_data_fields[1].field_type, FormFieldType::File);
        assert_eq!(
            upload.form_data_fields[1].file_name.as_deref(),
            Some("front.png")
        );
        assert_eq!(
            upload.form_data_fields[1].mime_type.as_deref(),
            Some("image/png")
        );
    }

    #[test]
    fn digest_and_ntlm_auth_survive_export_and_import() {
        let mut imported = fixture();
        let auth = &mut imported.collection.settings.as_mut().unwrap().auth;
        auth.auth_type = AuthType::Digest;
        auth.digest_username = "digest-user".into();
        auth.digest_password = "digest-pass".into();
        let folder_auth = imported.groups[0].auth.as_mut().unwrap();
        folder_auth.auth_type = AuthType::Ntlm;
        folder_auth.ntlm_username = "ntlm-user".into();
        folder_auth.ntlm_password = "ntlm-pass".into();
        folder_auth.ntlm_domain = "CORP".into();
        let request = &mut imported.groups[0].requests[0];
        request.auth_type = AuthType::Ntlm;
        request.ntlm_username = "req-user".into();
        request.ntlm_password = "req-pass".into();
        request.ntlm_domain = "DOM".into();

        let text = export(&imported, WITH_SECRETS);
        let outcome = crate::import::opencollection::import(&text).unwrap();
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        let back = &outcome.collections[0];
        let auth = &back.collection.settings.as_deref().unwrap().auth;
        assert_eq!(
            (
                auth.auth_type.clone(),
                auth.digest_username.as_str(),
                auth.digest_password.as_str(),
            ),
            (AuthType::Digest, "digest-user", "digest-pass")
        );
        let folder_auth = back.groups[0].auth.as_ref().unwrap();
        assert_eq!(
            (
                folder_auth.auth_type.clone(),
                folder_auth.ntlm_username.as_str(),
                folder_auth.ntlm_password.as_str(),
                folder_auth.ntlm_domain.as_str(),
            ),
            (AuthType::Ntlm, "ntlm-user", "ntlm-pass", "CORP")
        );
        let request = back
            .groups
            .iter()
            .flat_map(|g| g.requests.iter())
            .find(|r| r.name == "List products")
            .unwrap();
        assert_eq!(
            (
                request.auth_type.clone(),
                request.ntlm_username.as_str(),
                request.ntlm_password.as_str(),
                request.ntlm_domain.as_str(),
            ),
            (AuthType::Ntlm, "req-user", "req-pass", "DOM")
        );
    }

    #[test]
    fn secrets_are_left_out_unless_asked_for() {
        let imported = fixture();
        let shared = export(&imported, ExportOptions::default());
        assert!(!shared.contains("demo-pass"), "{shared}");
        assert!(!shared.contains("super-secret"), "{shared}");
        assert!(shared.contains("{{apiKey}}"), "a variable reference stays");
        let full = export(&imported, WITH_SECRETS);
        assert!(full.contains("demo-pass"));
        assert!(full.contains("super-secret"));
    }

    #[test]
    fn secret_variables_never_export_their_values() {
        let mut imported = fixture();
        imported
            .collection
            .variables
            .push(rustman_core::domain::environment::EnvVariable {
                key: "local_secret".into(),
                value: "do-not-leak".into(),
                secret: true,
                ..rustman_core::domain::environment::EnvVariable::new(String::new(), String::new())
            });
        let text = export(&imported, WITH_SECRETS);
        assert!(!text.contains("do-not-leak"), "{text}");
        assert!(text.contains("secret: true"), "{text}");
    }
}
