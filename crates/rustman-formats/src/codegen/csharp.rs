use super::{Prepared, PreparedBody, PreparedValue, form_urlencoded};

pub(super) fn generate(req: &Prepared) -> String {
    let needs_io = match &req.body {
        PreparedBody::Form {
            multipart: true,
            fields,
        } => fields
            .iter()
            .any(|field| matches!(field.value, PreparedValue::File { .. })),
        _ => false,
    };
    let mut lines = vec!["using System;".to_owned()];
    if needs_io {
        lines.push("using System.IO;".to_owned());
    }
    lines.push("using System.Net.Http;".to_owned());
    lines.push("using System.Net.Http.Headers;".to_owned());
    lines.push("using System.Text;".to_owned());
    lines.push(String::new());
    if let Some(note) = &req.auth_note {
        lines.push(format!("// {note}"));
    }
    lines.push("using var client = new HttpClient();".to_owned());
    lines.push(format!(
        "using var request = new HttpRequestMessage(new HttpMethod({}), {});",
        string(req.method),
        string(&req.url)
    ));
    let headers = req.manual_headers();
    let content_type = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.clone());
    for (name, value) in &headers {
        if name.eq_ignore_ascii_case("content-type") {
            continue;
        }
        lines.push(format!(
            "request.Headers.TryAddWithoutValidation({}, {});",
            string(name),
            string(value)
        ));
    }
    append_content(req, content_type.as_deref(), &mut lines);
    lines.push(String::new());
    lines.push("using var response = await client.SendAsync(request);".to_owned());
    lines.push("Console.WriteLine((int)response.StatusCode);".to_owned());
    lines.push("Console.WriteLine(await response.Content.ReadAsStringAsync());".to_owned());
    lines.join("\n")
}

fn append_content(req: &Prepared, content_type: Option<&str>, lines: &mut Vec<String>) {
    match &req.body {
        PreparedBody::None => {}
        PreparedBody::Raw(text) => {
            lines.push(format!(
                "request.Content = new StringContent({}, Encoding.UTF8);",
                string(text)
            ));
            set_content_type(lines, content_type.unwrap_or("text/plain"));
        }
        PreparedBody::Form {
            multipart: false,
            fields,
        } => {
            let encoded = form_urlencoded(fields);
            lines.push(format!(
                "request.Content = new StringContent({}, Encoding.UTF8);",
                string(&encoded)
            ));
            set_content_type(
                lines,
                content_type.unwrap_or("application/x-www-form-urlencoded"),
            );
        }
        PreparedBody::Form {
            multipart: true,
            fields,
        } => {
            lines.push("var content = new MultipartFormDataContent();".to_owned());
            for field in fields {
                match &field.value {
                    PreparedValue::Text(value) => {
                        lines.push(format!(
                            "content.Add(new StringContent({}, Encoding.UTF8), {});",
                            string(value),
                            string(&field.name)
                        ));
                    }
                    PreparedValue::File { path, mime_type } => {
                        let name = string(&field.name);
                        let file = string(path);
                        lines.push(format!(
                            "var file = new ByteArrayContent(File.ReadAllBytes({file}));"
                        ));
                        if let Some(mime) = mime_type {
                            lines.push(format!(
                                "file.Headers.ContentType = MediaTypeHeaderValue.Parse({});",
                                string(mime)
                            ));
                        }
                        lines.push(format!("content.Add(file, {name}, {file});"));
                    }
                }
            }
            lines.push("request.Content = content;".to_owned());
        }
    }
}

fn set_content_type(lines: &mut Vec<String>, value: &str) {
    lines.push(format!(
        "request.Content.Headers.ContentType = MediaTypeHeaderValue.Parse({});",
        string(value)
    ));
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
            '\0' => out.push_str("\\0"),
            ch if ch.is_control() => {
                out.push_str(&format!("\\u{:04x}", u32::from(ch)));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
