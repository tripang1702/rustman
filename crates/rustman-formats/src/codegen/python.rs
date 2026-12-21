use super::{Prepared, PreparedBody, PreparedValue};

pub(super) fn generate_requests(req: &Prepared) -> String {
    let headers = req.manual_headers();
    let mut lines = vec!["import requests".to_owned()];
    if let Some(note) = &req.auth_note {
        lines.push(format!("# {note}"));
    }
    lines.push(String::new());
    lines.push(format!("url = {}", string(&req.url)));
    lines.push(String::new());
    if !headers.is_empty() {
        lines.push("headers = {".to_owned());
        for (name, value) in &headers {
            lines.push(format!("    {}: {},", string(name), string(value)));
        }
        lines.push("}".to_owned());
        lines.push(String::new());
    }
    let mut arguments = vec![string(req.method), "url".to_owned()];
    if !headers.is_empty() {
        arguments.push("headers=headers".to_owned());
    }
    match &req.body {
        PreparedBody::None => {}
        PreparedBody::Raw(text) => {
            lines.push(format!("data = {}", string(text)));
            lines.push(String::new());
            arguments.push("data=data".to_owned());
        }
        PreparedBody::Form {
            multipart: false,
            fields,
        } => {
            lines.push("data = [".to_owned());
            for field in fields {
                if let PreparedValue::Text(value) = &field.value {
                    lines.push(format!("    ({}, {}),", string(&field.name), string(value)));
                }
            }
            lines.push("]".to_owned());
            lines.push(String::new());
            arguments.push("data=data".to_owned());
        }
        PreparedBody::Form {
            multipart: true,
            fields,
        } => {
            let text_fields: Vec<_> = fields
                .iter()
                .filter(|field| matches!(field.value, PreparedValue::Text(_)))
                .collect();
            if !text_fields.is_empty() {
                lines.push("data = [".to_owned());
                for field in text_fields {
                    let PreparedValue::Text(value) = &field.value else {
                        unreachable!("filtered to text fields");
                    };
                    lines.push(format!("    ({}, {}),", string(&field.name), string(value)));
                }
                lines.push("]".to_owned());
                lines.push(String::new());
                arguments.push("data=data".to_owned());
            }
            lines.push("files = [".to_owned());
            for field in fields {
                if let PreparedValue::File { path, mime_type } = &field.value {
                    let file = match mime_type {
                        Some(mime) => format!(
                            "({}, open({}, \"rb\"), {})",
                            string(path),
                            string(path),
                            string(mime)
                        ),
                        None => format!("({}, open({}, \"rb\"))", string(path), string(path)),
                    };
                    lines.push(format!("    ({}, {}),", string(&field.name), file));
                }
            }
            lines.push("]".to_owned());
            lines.push(String::new());
            arguments.push("files=files".to_owned());
        }
    }
    lines.push(format!(
        "response = requests.request({})",
        arguments.join(", ")
    ));
    lines.push("print(response.status_code)".to_owned());
    lines.push("print(response.text)".to_owned());
    lines.join("\n")
}

pub(super) fn generate_httpx(req: &Prepared) -> String {
    let headers = req.manual_headers();
    let mut lines = vec!["import httpx".to_owned()];
    if let Some(note) = &req.auth_note {
        lines.push(format!("# {note}"));
    }
    lines.push(String::new());
    lines.push(format!("url = {}", string(&req.url)));
    lines.push(String::new());
    if !headers.is_empty() {
        lines.push("headers = {".to_owned());
        for (name, value) in &headers {
            lines.push(format!("    {}: {},", string(name), string(value)));
        }
        lines.push("}".to_owned());
        lines.push(String::new());
    }
    let mut arguments = vec![string(req.method), "url".to_owned()];
    if !headers.is_empty() {
        arguments.push("headers=headers".to_owned());
    }
    match &req.body {
        PreparedBody::None => {}
        PreparedBody::Raw(text) => {
            lines.push(format!("content = {}", string(text)));
            lines.push(String::new());
            arguments.push("content=content".to_owned());
        }
        PreparedBody::Form {
            multipart: false,
            fields,
        } => {
            lines.push("data = [".to_owned());
            for field in fields {
                if let PreparedValue::Text(value) = &field.value {
                    lines.push(format!("    ({}, {}),", string(&field.name), string(value)));
                }
            }
            lines.push("]".to_owned());
            lines.push(String::new());
            arguments.push("data=data".to_owned());
        }
        PreparedBody::Form {
            multipart: true,
            fields,
        } => {
            let text_fields: Vec<_> = fields
                .iter()
                .filter(|field| matches!(field.value, PreparedValue::Text(_)))
                .collect();
            if !text_fields.is_empty() {
                lines.push("data = [".to_owned());
                for field in text_fields {
                    let PreparedValue::Text(value) = &field.value else {
                        unreachable!("filtered to text fields");
                    };
                    lines.push(format!("    ({}, {}),", string(&field.name), string(value)));
                }
                lines.push("]".to_owned());
                lines.push(String::new());
                arguments.push("data=data".to_owned());
            }
            lines.push("files = [".to_owned());
            for field in fields {
                if let PreparedValue::File { path, mime_type } = &field.value {
                    let file = match mime_type {
                        Some(mime) => format!(
                            "({}, open({}, \"rb\"), {})",
                            string(path),
                            string(path),
                            string(mime)
                        ),
                        None => format!("({}, open({}, \"rb\"))", string(path), string(path)),
                    };
                    lines.push(format!("    ({}, {}),", string(&field.name), file));
                }
            }
            lines.push("]".to_owned());
            lines.push(String::new());
            arguments.push("files=files".to_owned());
        }
    }
    lines.push(format!(
        "response = httpx.request({})",
        arguments.join(", ")
    ));
    lines.push("print(response.status_code)".to_owned());
    lines.push("print(response.text)".to_owned());
    lines.join("\n")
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
            ch if ch.is_control() => {
                out.push_str(&format!("\\u{:04x}", u32::from(ch)));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
