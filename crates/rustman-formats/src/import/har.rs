//! HTTP Archive (HAR 1.2) files: import entries as requests, export requests
//! as entries.

use serde_json::Value;

use rustman_core::domain::{
    collection::{Collection, SavedRequest},
    group::ImportedCollection,
    request::{BodyType, FormField, FormFieldType, HttpMethod, reconcile_url_params},
};
use rustman_core::text::is_json_document;

use super::common::{form_text, key_value};
use super::{ImportOutcome, yaml};

/// A HAR file as one collection with a request per entry.
pub fn import(input: &str) -> Result<ImportOutcome, String> {
    let value = parse(input)?;
    let log = value
        .get("log")
        .and_then(Value::as_object)
        .ok_or("not a HAR file (missing 'log')")?;
    let entries = log
        .get("entries")
        .and_then(Value::as_array)
        .ok_or("not a HAR file (missing 'log.entries')")?;
    let name = log
        .get("pages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|page| page.get("title").and_then(Value::as_str))
        .map(str::trim)
        .find(|title| !title.is_empty())
        .unwrap_or("Imported HAR")
        .to_owned();
    let collection = Collection::new(name);
    let mut warnings = Vec::new();
    let mut requests = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if let Some(req) = request_from_entry(&collection.id, entry, index, &mut warnings) {
            requests.push(req);
        }
    }
    Ok(ImportOutcome {
        collections: vec![ImportedCollection {
            collection,
            requests,
            groups: Vec::new(),
        }],
        warnings,
        ..ImportOutcome::default()
    })
}

fn parse(input: &str) -> Result<Value, String> {
    match serde_json::from_str(input) {
        Ok(value) => Ok(value),
        Err(e) if input.trim_start().starts_with(['{', '[']) => Err(format!("Not valid JSON: {e}")),
        Err(_) => yaml::to_json(input).map_err(|e| format!("Not JSON or YAML: {e}")),
    }
}

fn request_from_entry(
    collection_id: &str,
    entry: &Value,
    index: usize,
    warnings: &mut Vec<String>,
) -> Option<SavedRequest> {
    let request = entry.get("request")?.as_object()?;
    let raw_method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET");
    let method: HttpMethod = raw_method.parse().unwrap_or_else(|_| {
        warnings.push(format!(
            "entry {} uses method {raw_method}, which Rustman can't send, so it was imported as GET",
            index + 1
        ));
        HttpMethod::Get
    });
    let raw_url = request.get("url").and_then(Value::as_str).unwrap_or("");
    let name = entry
        .get("_name")
        .or_else(|| request.get("_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(
            || format!("{} {}", method.as_str(), url_name(raw_url)),
            str::to_owned,
        );
    let mut req = SavedRequest::new_in(collection_id.to_owned(), name);
    req.method = method;
    let (url, params) = reconcile_url_params(raw_url, &[]);
    req.url = url;
    req.params = params;

    let mut headers: Vec<_> = request
        .get("headers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|header| {
            let key = header.get("name").and_then(Value::as_str)?.trim();
            if key.is_empty() || key.starts_with(':') {
                return None;
            }
            let value = header.get("value").and_then(Value::as_str).unwrap_or("");
            Some(key_value(key, value, true))
        })
        .collect();
    if !headers.iter().any(|h| h.key.eq_ignore_ascii_case("cookie"))
        && let Some(cookie) = cookie_header(request.get("cookies"))
    {
        headers.push(key_value("Cookie", &cookie, true));
    }
    req.headers = headers;

    apply_post_data(&mut req, request.get("postData"));
    Some(req)
}

fn url_name(url: &str) -> String {
    let without_fragment = url.split('#').next().unwrap_or(url);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let path = without_query
        .find("://")
        .and_then(|i| {
            without_query[i + 3..]
                .find('/')
                .map(|j| &without_query[i + 3 + j..])
        })
        .unwrap_or(without_query);
    if path.is_empty() || path == "/" {
        without_query.to_owned()
    } else {
        path.to_owned()
    }
}

fn cookie_header(cookies: Option<&Value>) -> Option<String> {
    let pairs: Vec<String> = cookies?
        .as_array()?
        .iter()
        .filter_map(|cookie| {
            let name = cookie.get("name").and_then(Value::as_str)?;
            if name.is_empty() {
                return None;
            }
            let value = cookie.get("value").and_then(Value::as_str).unwrap_or("");
            Some(format!("{name}={value}"))
        })
        .collect();
    (!pairs.is_empty()).then(|| pairs.join("; "))
}

fn apply_post_data(req: &mut SavedRequest, post: Option<&Value>) {
    let Some(post) = post.and_then(Value::as_object) else {
        return;
    };
    let mime = post
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let text = post.get("text").and_then(Value::as_str);
    let params = post.get("params").and_then(Value::as_array);

    if let Some(params) = params.filter(|params| !params.is_empty()) {
        let multipart = mime.contains("multipart");
        let fields: Vec<FormField> = params
            .iter()
            .filter_map(|param| {
                let key = param.get("name").and_then(Value::as_str)?;
                if key.is_empty() {
                    return None;
                }
                let file_name = param
                    .get("fileName")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty());
                if multipart && file_name.is_some() {
                    let mut field = form_text(key, "", true);
                    field.field_type = FormFieldType::File;
                    field.file_name = file_name.map(str::to_owned);
                    field.mime_type = param
                        .get("contentType")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    Some(field)
                } else {
                    let value = param
                        .get("value")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    Some(form_text(key, value, true))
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

    if let Some(text) = text.filter(|text| !text.is_empty()) {
        text.clone_into(&mut req.body);
        if mime.contains("graphql") {
            req.body_type = BodyType::GraphQL;
        } else if mime.contains("xml") {
            req.body_type = BodyType::Xml;
        } else if mime.contains("json")
            || ((mime.is_empty() || mime.contains("text/plain")) && is_json_document(text))
        {
            req.body_type = BodyType::Json;
        } else if (mime.is_empty() || mime.contains("text/plain")) && looks_like_xml(text) {
            req.body_type = BodyType::Xml;
        } else {
            req.body_type = BodyType::Text;
        }
    }
}

fn looks_like_xml(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("<?xml") || trimmed.starts_with('<')
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustman_core::domain::request::AuthType;

    #[test]
    fn fixture_entries_become_requests() {
        let outcome = import(include_str!("../../tests/fixtures/har-sample.har")).unwrap();
        assert!(outcome.warnings.is_empty());
        let ic = &outcome.collections[0];
        assert_eq!(ic.collection.name, "Storefront HAR");
        assert_eq!(ic.requests.len(), 2);

        let list = &ic.requests[0];
        assert_eq!(list.method, HttpMethod::Get);
        assert_eq!(
            list.url,
            "https://api.example.com/products?page=2&sort=name"
        );
        assert_eq!(
            list.params
                .iter()
                .map(|p| (p.key.as_str(), p.value.as_str()))
                .collect::<Vec<_>>(),
            [("page", "2"), ("sort", "name")]
        );
        assert_eq!(list.headers.len(), 1, "HTTP/2 pseudo-headers are skipped");
        assert_eq!(list.headers[0].key, "Accept");
        assert_eq!(list.auth_type, AuthType::None);

        let create = &ic.requests[1];
        assert_eq!(create.name, "Create product");
        assert_eq!(create.method, HttpMethod::Post);
        assert_eq!(create.body_type, BodyType::Json);
        assert!(create.body.contains("Keyboard"));
        assert!(
            create
                .headers
                .iter()
                .any(|h| h.key == "Cookie" && h.value == "session=abc123")
        );
    }

    #[test]
    fn exported_har_imports_back_as_the_same_requests() {
        let imported = import(include_str!("../../tests/fixtures/har-sample.har")).unwrap();
        let ic = &imported.collections[0];
        let text = crate::export::har::export(ic, crate::import::ExportOptions::default());
        let back = import(&text).unwrap();
        let again = &back.collections[0];
        assert_eq!(again.requests.len(), ic.requests.len());
        for (before, after) in ic.requests.iter().zip(&again.requests) {
            assert_eq!(before.method, after.method);
            assert_eq!(before.url, after.url);
            assert_eq!(
                before
                    .params
                    .iter()
                    .map(|p| (p.key.as_str(), p.value.as_str(), p.enabled))
                    .collect::<Vec<_>>(),
                after
                    .params
                    .iter()
                    .map(|p| (p.key.as_str(), p.value.as_str(), p.enabled))
                    .collect::<Vec<_>>()
            );
            assert_eq!(before.body_type, after.body_type);
            assert_eq!(before.body, after.body);
        }
    }
}
