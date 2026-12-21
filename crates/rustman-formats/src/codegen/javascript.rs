use super::{Prepared, PreparedBody, PreparedValue};

pub(super) fn generate_fetch(req: &Prepared) -> String {
    let headers = req.manual_headers();
    let mut lines = Vec::new();
    if let Some(note) = &req.auth_note {
        lines.push(format!("// {note}"));
    }
    lines.push(format!("const url = {};", string(&req.url)));
    if !headers.is_empty() {
        lines.push("const headers = {".to_owned());
        for (name, value) in &headers {
            lines.push(format!("  {}: {},", string(name), string(value)));
        }
        lines.push("};".to_owned());
    }
    let body_property = body(req, &mut lines);
    lines.push("const response = await fetch(url, {".to_owned());
    lines.push(format!("  method: {},", string(req.method)));
    if !headers.is_empty() {
        lines.push("  headers,".to_owned());
    }
    if let Some(property) = body_property {
        lines.push(format!("  {property}"));
    }
    lines.push("});".to_owned());
    lines.push("console.log(response.status);".to_owned());
    lines.push("console.log(await response.text());".to_owned());
    lines.join("\n")
}

pub(super) fn generate_axios(req: &Prepared) -> String {
    let headers = req.manual_headers();
    let mut lines = vec!["import axios from \"axios\";".to_owned()];
    if let Some(note) = &req.auth_note {
        lines.push(format!("// {note}"));
    }
    lines.push(String::new());
    lines.push(format!("const url = {};", string(&req.url)));
    if !headers.is_empty() {
        lines.push("const headers = {".to_owned());
        for (name, value) in &headers {
            lines.push(format!("  {}: {},", string(name), string(value)));
        }
        lines.push("};".to_owned());
    }
    let data = body(req, &mut lines).is_some();
    lines.push("const response = await axios.request({".to_owned());
    lines.push(format!(
        "  method: {},",
        string(&req.method.to_ascii_lowercase())
    ));
    lines.push("  url,".to_owned());
    if !headers.is_empty() {
        lines.push("  headers,".to_owned());
    }
    if data {
        let name = match &req.body {
            PreparedBody::Raw(_) => "payload",
            PreparedBody::Form { .. } => "body",
            PreparedBody::None => unreachable!("data is only set for a body"),
        };
        lines.push(format!("  data: {name},"));
    }
    lines.push("});".to_owned());
    lines.push("console.log(response.status);".to_owned());
    lines.push("console.log(response.data);".to_owned());
    lines.join("\n")
}

fn body(req: &Prepared, lines: &mut Vec<String>) -> Option<String> {
    match &req.body {
        PreparedBody::None => None,
        PreparedBody::Raw(text) => {
            lines.push(format!("const payload = {};", string(text)));
            Some("body: payload,".to_owned())
        }
        PreparedBody::Form {
            multipart: false,
            fields,
        } => {
            lines.push("const body = new URLSearchParams([".to_owned());
            for field in fields {
                if let PreparedValue::Text(value) = &field.value {
                    lines.push(format!("  [{}, {}],", string(&field.name), string(value)));
                }
            }
            lines.push("]);".to_owned());
            Some("body,".to_owned())
        }
        PreparedBody::Form {
            multipart: true,
            fields,
        } => {
            lines.push("const body = new FormData();".to_owned());
            for field in fields {
                match &field.value {
                    PreparedValue::Text(value) => {
                        lines.push(format!(
                            "body.append({}, {});",
                            string(&field.name),
                            string(value)
                        ));
                    }
                    PreparedValue::File { path, mime_type } => {
                        let blob = match mime_type {
                            Some(mime) => format!(
                                "new Blob([/* contents of {} */], {{ type: {} }})",
                                path,
                                string(mime)
                            ),
                            None => format!("new Blob([/* contents of {path} */])"),
                        };
                        lines.push(format!(
                            "body.append({}, {}, {});",
                            string(&field.name),
                            blob,
                            string(path)
                        ));
                    }
                }
            }
            Some("body,".to_owned())
        }
    }
}

fn string(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            ch if ch.is_control() => {
                out.push_str(&format!("\\u{:04x}", u32::from(ch)));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
