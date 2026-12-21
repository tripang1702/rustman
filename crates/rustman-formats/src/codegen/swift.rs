use super::{Prepared, PreparedBody, PreparedValue, disposition_name, form_urlencoded};

const BOUNDARY: &str = "----RustmanBoundary";

pub(super) fn generate(req: &Prepared) -> String {
    let mut lines = vec!["import Foundation".to_owned(), String::new()];
    if let Some(note) = &req.auth_note {
        lines.push(format!("// {note}"));
    }
    lines.push(format!("let url = URL(string: {})!", string(&req.url)));
    lines.push("var request = URLRequest(url: url)".to_owned());
    lines.push(format!("request.httpMethod = {}", string(req.method)));
    let headers = req.manual_headers();
    for (name, value) in &headers {
        lines.push(format!(
            "request.setValue({}, forHTTPHeaderField: {})",
            string(value),
            string(name)
        ));
    }
    match &req.body {
        PreparedBody::None => {}
        PreparedBody::Raw(text) => {
            lines.push(format!("request.httpBody = Data({}.utf8)", string(text)));
        }
        PreparedBody::Form {
            multipart: false,
            fields,
        } => {
            lines.push(format!(
                "request.httpBody = Data({}.utf8)",
                string(&form_urlencoded(fields))
            ));
        }
        PreparedBody::Form {
            multipart: true,
            fields,
        } => {
            lines.push(format!("let boundary = \"{BOUNDARY}\""));
            lines.push("var body = Data()".to_owned());
            for field in fields {
                match &field.value {
                    PreparedValue::Text(value) => {
                        let piece = format!(
                            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{value}\r\n",
                            disposition_name(&field.name)
                        );
                        lines.push(format!("body.append(Data({}.utf8))", string(&piece)));
                    }
                    PreparedValue::File { path, mime_type } => {
                        let mut header = format!(
                            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n",
                            disposition_name(&field.name),
                            disposition_name(path)
                        );
                        if let Some(mime) = mime_type {
                            header.push_str(&format!("Content-Type: {mime}\r\n"));
                        }
                        header.push_str("\r\n");
                        lines.push(format!("body.append(Data({}.utf8))", string(&header)));
                        lines.push(format!(
                            "body.append(try Data(contentsOf: URL(fileURLWithPath: {})))",
                            string(path)
                        ));
                        lines.push("body.append(Data(\"\\r\\n\".utf8))".to_owned());
                    }
                }
            }
            let closing = format!("--{BOUNDARY}--\r\n");
            lines.push(format!("body.append(Data({}.utf8))", string(&closing)));
            lines.push("request.httpBody = body".to_owned());
            lines.push(
                "request.setValue(\"multipart/form-data; boundary=\\(boundary)\", forHTTPHeaderField: \"Content-Type\")"
                    .to_owned(),
            );
        }
    }
    lines.push(String::new());
    lines.push("let semaphore = DispatchSemaphore(value: 0)".to_owned());
    lines.push("URLSession.shared.dataTask(with: request) { data, response, error in".to_owned());
    lines.push("    if let error = error {".to_owned());
    lines.push("        print(error)".to_owned());
    lines.push("        semaphore.signal()".to_owned());
    lines.push("        return".to_owned());
    lines.push("    }".to_owned());
    lines.push("    if let httpResponse = response as? HTTPURLResponse {".to_owned());
    lines.push("        print(httpResponse.statusCode)".to_owned());
    lines.push("    }".to_owned());
    lines.push(
        "    if let data = data, let text = String(data: data, encoding: .utf8) {".to_owned(),
    );
    lines.push("        print(text)".to_owned());
    lines.push("    }".to_owned());
    lines.push("    semaphore.signal()".to_owned());
    lines.push("}.resume()".to_owned());
    lines.push("semaphore.wait()".to_owned());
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
            '\0' => out.push_str("\\0"),
            ch if ch.is_control() => {
                out.push_str(&format!("\\u{{{:x}}}", u32::from(ch)));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
