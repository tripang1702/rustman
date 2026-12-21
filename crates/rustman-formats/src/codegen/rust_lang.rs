use super::{Prepared, PreparedBody, PreparedValue};

pub(super) fn generate(req: &Prepared) -> String {
    let mut lines = Vec::new();
    if let Some(note) = &req.auth_note {
        lines.push(format!("// {note}"));
    }
    lines.push("use std::error::Error;".to_owned());
    lines.push(String::new());
    lines.push("#[tokio::main]".to_owned());
    lines.push("async fn main() -> Result<(), Box<dyn Error>> {".to_owned());
    lines.push("    let client = reqwest::Client::new();".to_owned());
    let form = body_setup(req, &mut lines);
    let headers = req.manual_headers();
    lines.push("    let response = client".to_owned());
    lines.push(format!(
        "        .request(reqwest::Method::{}, {})",
        req.method,
        string(&req.url)
    ));
    for (name, value) in &headers {
        lines.push(format!(
            "        .header({}, {})",
            string(name),
            string(value)
        ));
    }
    if let Some(form) = form {
        lines.push(format!("        {form}"));
    }
    lines.push("        .send()".to_owned());
    lines.push("        .await?;".to_owned());
    lines.push("    println!(\"{}\", response.status());".to_owned());
    lines.push("    println!(\"{}\", response.text().await?);".to_owned());
    lines.push("    Ok(())".to_owned());
    lines.push("}".to_owned());
    lines.join("\n")
}

fn body_setup(req: &Prepared, lines: &mut Vec<String>) -> Option<String> {
    match &req.body {
        PreparedBody::None => None,
        PreparedBody::Raw(text) => Some(format!(".body({})", string(text))),
        PreparedBody::Form {
            multipart: false,
            fields,
        } => {
            let mut pairs = Vec::new();
            for field in fields {
                if let PreparedValue::Text(value) = &field.value {
                    pairs.push(format!("({}, {})", string(&field.name), string(value)));
                }
            }
            Some(format!(".form(&[{}])", pairs.join(", ")))
        }
        PreparedBody::Form {
            multipart: true,
            fields,
        } => {
            lines.push("    let form = reqwest::multipart::Form::new()".to_owned());
            for field in fields {
                match &field.value {
                    PreparedValue::Text(value) => {
                        lines.push(format!(
                            "        .text({}, {})",
                            string(&field.name),
                            string(value)
                        ));
                    }
                    PreparedValue::File { path, mime_type } => {
                        let mut part = format!(
                            "reqwest::multipart::Part::bytes(std::fs::read({})?).file_name({})",
                            string(path),
                            string(path)
                        );
                        if let Some(mime) = mime_type {
                            part.push_str(&format!(".mime_str({})?", string(mime)));
                        }
                        lines.push(format!("        .part({}, {part})", string(&field.name)));
                    }
                }
            }
            lines.push("        ;".to_owned());
            Some(".multipart(form)".to_owned())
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
