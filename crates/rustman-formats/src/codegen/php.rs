use super::{Prepared, PreparedBody, PreparedValue};

pub(super) fn generate(req: &Prepared) -> String {
    let mut lines = Vec::new();
    lines.push("<?php".to_owned());
    if let Some(note) = &req.auth_note {
        lines.push(format!("// {note}"));
    }
    lines.push(format!("$ch = curl_init({});", string(&req.url)));
    lines.push("curl_setopt_array($ch, [".to_owned());
    lines.push(format!(
        "    CURLOPT_CUSTOMREQUEST => {},",
        string(req.method)
    ));
    let headers = req.manual_headers();
    if !headers.is_empty() {
        lines.push("    CURLOPT_HTTPHEADER => [".to_owned());
        for (name, value) in &headers {
            lines.push(format!("        {},", string(&format!("{name}: {value}"))));
        }
        lines.push("    ],".to_owned());
    }
    match &req.body {
        PreparedBody::None => {}
        PreparedBody::Raw(text) => {
            lines.push(format!("    CURLOPT_POSTFIELDS => {},", string(text)));
        }
        PreparedBody::Form {
            multipart: false,
            fields,
        } => {
            lines.push("    CURLOPT_POSTFIELDS => http_build_query([".to_owned());
            for field in fields {
                if let PreparedValue::Text(value) = &field.value {
                    lines.push(format!(
                        "        {} => {},",
                        string(&field.name),
                        string(value)
                    ));
                }
            }
            lines.push("    ]),".to_owned());
        }
        PreparedBody::Form {
            multipart: true,
            fields,
        } => {
            lines.push("    CURLOPT_POSTFIELDS => [".to_owned());
            for field in fields {
                match &field.value {
                    PreparedValue::Text(value) => {
                        lines.push(format!(
                            "        {} => {},",
                            string(&field.name),
                            string(value)
                        ));
                    }
                    PreparedValue::File { path, mime_type } => {
                        let file = match mime_type {
                            Some(mime) => format!(
                                "new CURLFile({}, {}, {})",
                                string(path),
                                string(mime),
                                string(path)
                            ),
                            None => format!("new CURLFile({})", string(path)),
                        };
                        lines.push(format!("        {} => {},", string(&field.name), file));
                    }
                }
            }
            lines.push("    ],".to_owned());
        }
    }
    lines.push("    CURLOPT_RETURNTRANSFER => true,".to_owned());
    lines.push("]);".to_owned());
    lines.push("$response = curl_exec($ch);".to_owned());
    lines.push("curl_close($ch);".to_owned());
    lines.push("echo $response;".to_owned());
    lines.join("\n")
}

fn string(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' => out.push_str("\\$"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() && u32::from(ch) <= 0xff => {
                out.push_str(&format!("\\x{:02x}", u32::from(ch)));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
