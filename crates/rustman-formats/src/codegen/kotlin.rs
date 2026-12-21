use super::{Prepared, PreparedBody, PreparedValue, form_urlencoded};

pub(super) fn generate(req: &Prepared) -> String {
    let mut lines = vec!["import okhttp3.MediaType.Companion.toMediaType".to_owned()];
    if req.body.is_multipart() {
        lines.push("import okhttp3.MultipartBody".to_owned());
        lines.push("import okhttp3.RequestBody.Companion.asRequestBody".to_owned());
        lines.push("import java.io.File".to_owned());
    }
    lines.push("import okhttp3.OkHttpClient".to_owned());
    lines.push("import okhttp3.Request".to_owned());
    lines.push("import okhttp3.RequestBody".to_owned());
    lines.push("import okhttp3.RequestBody.Companion.toRequestBody".to_owned());
    lines.push(String::new());
    if let Some(note) = &req.auth_note {
        lines.push(format!("// {note}"));
    }
    lines.push("val client = OkHttpClient()".to_owned());
    let body = body_setup(req, &mut lines);
    lines.push("val request = Request.Builder()".to_owned());
    lines.push(format!("    .url({})", string(&req.url)));
    for (name, value) in &req.manual_headers() {
        lines.push(format!("    .header({}, {})", string(name), string(value)));
    }
    lines.push(format!("    .method({}, {body})", string(req.method)));
    lines.push("    .build()".to_owned());
    lines.push(String::new());
    lines.push("client.newCall(request).execute().use { response ->".to_owned());
    lines.push("    println(response.code)".to_owned());
    lines.push("    println(response.body?.string())".to_owned());
    lines.push("}".to_owned());
    lines.join("\n")
}

fn body_setup(req: &Prepared, lines: &mut Vec<String>) -> String {
    match &req.body {
        PreparedBody::None => {
            if matches!(req.method, "GET" | "HEAD") {
                "null".to_owned()
            } else {
                "ByteArray(0).toRequestBody(null)".to_owned()
            }
        }
        PreparedBody::Raw(text) => {
            let raw_type = req
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map_or_else(
                    || "null".to_owned(),
                    |(_, value)| format!("{}.toMediaType()", string(value)),
                );
            lines.push(format!(
                "val body = {}.toRequestBody({raw_type})",
                string(text)
            ));
            lines.push(String::new());
            "body".to_owned()
        }
        PreparedBody::Form {
            multipart: false,
            fields,
        } => {
            let encoded = form_urlencoded(fields);
            let content_type = req
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map_or("application/x-www-form-urlencoded", |(_, value)| {
                    value.as_str()
                });
            lines.push(format!(
                "val body = {}.toRequestBody({}.toMediaType())",
                string(&encoded),
                string(content_type)
            ));
            lines.push(String::new());
            "body".to_owned()
        }
        PreparedBody::Form {
            multipart: true,
            fields,
        } => {
            lines.push("val form = MultipartBody.Builder()".to_owned());
            lines.push("    .setType(MultipartBody.FORM)".to_owned());
            for field in fields {
                match &field.value {
                    PreparedValue::Text(value) => {
                        lines.push(format!(
                            "    .addFormDataPart({}, {})",
                            string(&field.name),
                            string(value)
                        ));
                    }
                    PreparedValue::File { path, mime_type } => {
                        let file = format!("File({}).asRequestBody(", string(path));
                        let file = match mime_type {
                            Some(mime) => format!("{file}{}.toMediaType())", string(mime)),
                            None => format!("{file}null)"),
                        };
                        lines.push(format!(
                            "    .addFormDataPart({}, {}, {file})",
                            string(&field.name),
                            string(path)
                        ));
                    }
                }
            }
            lines.push("    .build()".to_owned());
            lines.push("val body = form".to_owned());
            lines.push(String::new());
            "body".to_owned()
        }
    }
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
            ch if ch.is_control() => {
                out.push_str(&format!("\\u{:04x}", u32::from(ch)));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
