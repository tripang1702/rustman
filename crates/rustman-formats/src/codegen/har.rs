use serde_json::{Value, json};

use super::{Prepared, PreparedBody, PreparedValue, form_urlencoded};

pub(super) fn generate(req: &Prepared) -> String {
    let request_headers = har_headers(req);
    let headers: Vec<Value> = request_headers
        .iter()
        .map(|(name, value)| json!({ "name": name, "value": value }))
        .collect();
    let query: Vec<Value> = req
        .query
        .iter()
        .map(|(name, value)| json!({ "name": name, "value": value }))
        .collect();
    let cookies = cookie_values(req);
    let post_data = post_data(req);
    let body_size: i64 = match &req.body {
        PreparedBody::None => 0,
        PreparedBody::Raw(text) => i64::try_from(text.len()).unwrap_or(i64::MAX),
        PreparedBody::Form {
            multipart: false,
            fields,
        } => i64::try_from(form_urlencoded(fields).len()).unwrap_or(i64::MAX),
        PreparedBody::Form {
            multipart: true, ..
        } => -1,
    };
    let mut request = json!({
        "method": req.method,
        "url": req.url,
        "httpVersion": "HTTP/1.1",
        "cookies": cookies,
        "headers": headers,
        "queryString": query,
        "headersSize": -1,
        "bodySize": body_size,
    });
    if let Some(post_data) = post_data {
        request["postData"] = post_data;
    }
    if let Some(note) = &req.auth_note {
        request["comment"] = json!(note);
    }
    let har = json!({
        "log": {
            "version": "1.2",
            "creator": {
                "name": "Rustman",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "entries": [{
                "startedDateTime": "1970-01-01T00:00:00.000Z",
                "time": 0,
                "request": request,
                "response": {
                    "status": 0,
                    "statusText": "",
                    "httpVersion": "HTTP/1.1",
                    "cookies": [],
                    "headers": [],
                    "content": {
                        "size": 0,
                        "mimeType": "x-unknown",
                    },
                    "redirectURL": "",
                    "headersSize": -1,
                    "bodySize": -1,
                },
                "cache": {},
                "timings": {
                    "send": 0,
                    "wait": 0,
                    "receive": 0,
                },
            }],
        },
    });
    serde_json::to_string_pretty(&har).unwrap_or_default()
}

fn har_headers(req: &Prepared) -> Vec<(String, String)> {
    let mut headers = req.manual_headers();
    if req.body.is_multipart() {
        headers.push(("Content-Type".to_owned(), "multipart/form-data".to_owned()));
    }
    headers
}

fn cookie_values(req: &Prepared) -> Vec<Value> {
    let Some((_, header)) = req
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("cookie"))
    else {
        return Vec::new();
    };
    header
        .split(';')
        .filter_map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let name = name.trim();
            if name.is_empty() {
                None
            } else {
                Some(json!({ "name": name, "value": value.trim() }))
            }
        })
        .collect()
}

fn post_data(req: &Prepared) -> Option<Value> {
    match &req.body {
        PreparedBody::None => None,
        PreparedBody::Raw(text) => {
            let mime_type = req
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map_or_else(|| "text/plain".to_owned(), |(_, value)| value.clone());
            Some(json!({
                "mimeType": mime_type,
                "text": text,
            }))
        }
        PreparedBody::Form {
            multipart: false,
            fields,
        } => {
            let params: Vec<Value> = fields
                .iter()
                .filter_map(|field| match &field.value {
                    PreparedValue::Text(value) => {
                        Some(json!({ "name": field.name, "value": value }))
                    }
                    PreparedValue::File { .. } => None,
                })
                .collect();
            Some(json!({
                "mimeType": "application/x-www-form-urlencoded",
                "text": form_urlencoded(fields),
                "params": params,
            }))
        }
        PreparedBody::Form {
            multipart: true,
            fields,
        } => {
            let params: Vec<Value> = fields
                .iter()
                .map(|field| match &field.value {
                    PreparedValue::Text(value) => {
                        json!({ "name": field.name, "value": value })
                    }
                    PreparedValue::File { path, mime_type } => {
                        let mut param = json!({
                            "name": field.name,
                            "fileName": path,
                        });
                        if let Some(mime) = mime_type {
                            param["contentType"] = json!(mime);
                        }
                        param
                    }
                })
                .collect();
            Some(json!({
                "mimeType": "multipart/form-data",
                "params": params,
            }))
        }
    }
}
