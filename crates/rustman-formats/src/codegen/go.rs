use super::{Prepared, PreparedBody, PreparedValue};

pub(super) fn generate(req: &Prepared) -> String {
    let raw = matches!(req.body, PreparedBody::Raw(_));
    let urlencoded = req.body.is_urlencoded();
    let multipart = req.body.is_multipart();
    let mut lines = Vec::new();
    if let Some(note) = &req.auth_note {
        lines.push(format!("// {note}"));
    }
    lines.push("package main".to_owned());
    lines.push(String::new());
    lines.push("import (".to_owned());
    let mut imports = vec!["fmt", "io", "net/http"];
    if multipart {
        imports.extend(["bytes", "mime/multipart", "os"]);
    }
    if urlencoded {
        imports.push("net/url");
    }
    if raw || urlencoded {
        imports.push("strings");
    }
    imports.sort_unstable();
    for import in imports {
        lines.push(format!("\t\"{import}\""));
    }
    lines.push(")".to_owned());
    lines.push(String::new());
    lines.push("func main() {".to_owned());
    let argument = body_setup(req, &mut lines);
    let headers = req.manual_headers();
    lines.push(format!(
        "\treq, err := http.NewRequest({}, {}, {argument})",
        string(req.method),
        string(&req.url)
    ));
    lines.push("\tif err != nil {".to_owned());
    lines.push("\t\tpanic(err)".to_owned());
    lines.push("\t}".to_owned());
    for (name, value) in &headers {
        lines.push(format!(
            "\treq.Header.Add({}, {})",
            string(name),
            string(value)
        ));
    }
    if multipart {
        lines.push("\treq.Header.Set(\"Content-Type\", writer.FormDataContentType())".to_owned());
    }
    lines.extend([
        "\tresp, err := http.DefaultClient.Do(req)".to_owned(),
        "\tif err != nil {".to_owned(),
        "\t\tpanic(err)".to_owned(),
        "\t}".to_owned(),
        "\tdefer resp.Body.Close()".to_owned(),
        "\tresponseBody, err := io.ReadAll(resp.Body)".to_owned(),
        "\tif err != nil {".to_owned(),
        "\t\tpanic(err)".to_owned(),
        "\t}".to_owned(),
        "\tfmt.Println(string(responseBody))".to_owned(),
        "}".to_owned(),
    ]);
    lines.join("\n")
}

fn body_setup(req: &Prepared, lines: &mut Vec<String>) -> &'static str {
    match &req.body {
        PreparedBody::None => "nil",
        PreparedBody::Raw(text) => {
            lines.push(format!("\tbody := strings.NewReader({})", string(text)));
            "body"
        }
        PreparedBody::Form {
            multipart: false,
            fields,
        } => {
            lines.push("\tform := url.Values{}".to_owned());
            for field in fields {
                if let PreparedValue::Text(value) = &field.value {
                    lines.push(format!(
                        "\tform.Add({}, {})",
                        string(&field.name),
                        string(value)
                    ));
                }
            }
            lines.push("\tbody := strings.NewReader(form.Encode())".to_owned());
            "body"
        }
        PreparedBody::Form {
            multipart: true,
            fields,
        } => {
            lines.push("\tvar body bytes.Buffer".to_owned());
            lines.push("\twriter := multipart.NewWriter(&body)".to_owned());
            for field in fields {
                match &field.value {
                    PreparedValue::Text(value) => {
                        lines.push(format!(
                            "\t_ = writer.WriteField({}, {})",
                            string(&field.name),
                            string(value)
                        ));
                    }
                    PreparedValue::File { path, .. } => {
                        lines.push(format!("\tfile, err := os.Open({})", string(path)));
                        lines.push("\tif err != nil {".to_owned());
                        lines.push("\t\tpanic(err)".to_owned());
                        lines.push("\t}".to_owned());
                        lines.push("\tdefer file.Close()".to_owned());
                        lines.push(format!(
                            "\tpart, err := writer.CreateFormFile({}, {})",
                            string(&field.name),
                            string(path)
                        ));
                        lines.push("\tif err != nil {".to_owned());
                        lines.push("\t\tpanic(err)".to_owned());
                        lines.push("\t}".to_owned());
                        lines.push("\tif _, err := io.Copy(part, file); err != nil {".to_owned());
                        lines.push("\t\tpanic(err)".to_owned());
                        lines.push("\t}".to_owned());
                    }
                }
            }
            lines.push("\t_ = writer.Close()".to_owned());
            "&body"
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
            ch if ch.is_control() => {
                out.push_str(&format!("\\u{:04x}", u32::from(ch)));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
