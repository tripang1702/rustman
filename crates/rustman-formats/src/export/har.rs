//! Collections as HTTP Archive (HAR 1.2) files.

use base64::Engine as _;
use serde_json::{Value, json};

use rustman_core::domain::collection::SavedRequest;
use rustman_core::domain::group::ImportedCollection;
use rustman_core::domain::request::{
    ApiKeyLocation, AuthType, BodyType, FormFieldType, graphql_body, reconcile_url_params,
};

use crate::import::ExportOptions;

/// The collection as a HAR 1.2 file, one entry per request. Credentials are
/// left out unless `options.include_secrets` is on.
pub fn export(imported: &ImportedCollection, options: ExportOptions) -> String {
    let imported = options.apply(imported);
    let entries: Vec<Value> = imported
        .all_requests()
        .into_iter()
        .map(export_entry)
        .collect();
    let har = json!({
        "log": {
            "version": "1.2",
            "creator": {
                "name": "Rustman",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "entries": entries,
        }
    });
    serde_json::to_string_pretty(&har).expect("plain data always serializes")
}

fn export_entry(req: &SavedRequest) -> Value {
    let (url, params) = reconcile_url_params(&req.url, &req.params);
    let mut headers: Vec<Value> = req
        .headers
        .iter()
        .filter(|h| h.enabled && !h.key.trim().is_empty())
        .map(|h| json!({ "name": h.key, "value": h.value }))
        .collect();
    let mut query: Vec<Value> = params
        .iter()
        .filter(|p| p.enabled && !p.is_blank())
        .map(|p| json!({ "name": p.key, "value": p.value }))
        .collect();
    add_auth(req, &mut headers, &mut query);
    let body_size = if req.body_type == BodyType::None {
        -1
    } else {
        i64::try_from(req.body.len()).unwrap_or(i64::MAX)
    };
    let mut request = json!({
        "method": req.method.as_str(),
        "url": url,
        "httpVersion": "HTTP/1.1",
        "cookies": [],
        "headers": headers,
        "queryString": query,
        "headersSize": -1,
        "bodySize": body_size,
    });
    if let Some(post) = export_post_data(req) {
        request["postData"] = post;
    }
    json!({
        "startedDateTime": "1970-01-01T00:00:00.000Z",
        "time": 0,
        "request": request,
        "response": {
            "status": 0,
            "statusText": "",
            "httpVersion": "HTTP/1.1",
            "cookies": [],
            "headers": [],
            "content": { "size": 0, "mimeType": "" },
            "redirectURL": "",
            "headersSize": -1,
            "bodySize": -1,
        },
        "cache": {},
        "timings": { "send": 0, "wait": 0, "receive": 0 },
    })
}

/// The auth Rustman sends as headers or query parameters, so the HAR is
/// usable after import. Schemes HAR has no place for are left to the
/// original headers.
fn add_auth(req: &SavedRequest, headers: &mut Vec<Value>, query: &mut Vec<Value>) {
    let has_header = |headers: &[Value], name: &str| {
        headers.iter().any(|h| {
            h.get("name")
                .and_then(Value::as_str)
                .is_some_and(|key| key.eq_ignore_ascii_case(name))
        })
    };
    match req.auth_type {
        AuthType::Bearer if !req.bearer_token.is_empty() => {
            if !has_header(headers, "authorization") {
                headers.push(json!({
                    "name": "Authorization",
                    "value": format!("Bearer {}", req.bearer_token),
                }));
            }
        }
        AuthType::Basic if !req.basic_user.is_empty() && !req.basic_pass.is_empty() => {
            if !has_header(headers, "authorization") {
                let pair = format!("{}:{}", req.basic_user, req.basic_pass);
                let encoded = base64::engine::general_purpose::STANDARD.encode(pair);
                headers.push(json!({
                    "name": "Authorization",
                    "value": format!("Basic {encoded}"),
                }));
            }
        }
        AuthType::ApiKey if !req.api_key_name.is_empty() && !req.api_key_value.is_empty() => {
            match req.api_key_location {
                ApiKeyLocation::Header if !has_header(headers, &req.api_key_name) => {
                    headers.push(json!({
                        "name": req.api_key_name,
                        "value": req.api_key_value,
                    }));
                }
                ApiKeyLocation::Query => query.push(json!({
                    "name": req.api_key_name,
                    "value": req.api_key_value,
                })),
                ApiKeyLocation::Header => {}
            }
        }
        AuthType::Cookie if !req.cookie_string.is_empty() && !has_header(headers, "cookie") => {
            headers.push(json!({ "name": "Cookie", "value": req.cookie_string }));
        }
        _ => {}
    }
}

fn export_post_data(req: &SavedRequest) -> Option<Value> {
    match req.body_type {
        BodyType::None => None,
        BodyType::Json => Some(json!({
            "mimeType": "application/json",
            "text": req.body,
        })),
        BodyType::Text => {
            let mime = if looks_like_xml(&req.body) {
                "application/xml"
            } else {
                "text/plain"
            };
            Some(json!({ "mimeType": mime, "text": req.body }))
        }
        BodyType::GraphQL => {
            let text = graphql_body(&req.body, &req.graphql_variables, &req.graphql_operation)
                .unwrap_or_else(|_| json!({ "query": req.body }).to_string());
            Some(json!({ "mimeType": "application/json", "text": text }))
        }
        BodyType::FormData => {
            let fields: Vec<&_> = req.form_data_fields.iter().filter(|f| f.enabled).collect();
            if fields.is_empty() {
                return None;
            }
            let multipart = fields.iter().any(|f| f.field_type == FormFieldType::File);
            let params: Vec<Value> = fields
                .iter()
                .map(|f| {
                    let mut value = json!({ "name": f.key, "value": f.value });
                    if f.field_type == FormFieldType::File {
                        if let Some(name) = &f.file_name {
                            value["fileName"] = json!(name);
                        }
                        if let Some(mime) = &f.mime_type {
                            value["contentType"] = json!(mime);
                        }
                    }
                    value
                })
                .collect();
            Some(if multipart {
                json!({ "mimeType": "multipart/form-data", "params": params })
            } else {
                json!({ "mimeType": "application/x-www-form-urlencoded", "params": params })
            })
        }
    }
}

fn looks_like_xml(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("<?xml") || trimmed.starts_with('<')
}
