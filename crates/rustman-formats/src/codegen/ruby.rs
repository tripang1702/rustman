use super::{Prepared, PreparedBody, PreparedValue, form_urlencoded};

pub(super) fn generate(req: &Prepared) -> String {
    let mut lines = vec![
        "require \"net/http\"".to_owned(),
        "require \"uri\"".to_owned(),
    ];
    if let Some(note) = &req.auth_note {
        lines.push(format!("# {note}"));
    }
    lines.push(String::new());
    lines.push(format!("uri = URI.parse({})", string(&req.url)));
    lines.push(format!("request = {}", request_constructor(req.method)));
    let headers = req.manual_headers();
    for (name, value) in &headers {
        lines.push(format!("request[{}] = {}", string(name), string(value)));
    }
    match &req.body {
        PreparedBody::None => {}
        PreparedBody::Raw(text) => {
            lines.push(format!("request.body = {}", string(text)));
        }
        PreparedBody::Form {
            multipart: false,
            fields,
        } => {
            lines.push(format!(
                "request.body = {}",
                string(&form_urlencoded(fields))
            ));
        }
        PreparedBody::Form {
            multipart: true,
            fields,
        } => {
            lines.push("request.set_form([".to_owned());
            for field in fields {
                match &field.value {
                    PreparedValue::Text(value) => {
                        lines.push(format!("  [{}, {}],", string(&field.name), string(value)));
                    }
                    PreparedValue::File { path, .. } => {
                        lines.push(format!(
                            "  [{}, File.open({}, \"rb\")],",
                            string(&field.name),
                            string(path)
                        ));
                    }
                }
            }
            lines.push("], \"multipart/form-data\")".to_owned());
        }
    }
    lines.push(String::new());
    lines.push("response = Net::HTTP.start(uri.host, uri.port, use_ssl: uri.scheme == \"https\") do |http|".to_owned());
    lines.push("  http.request(request)".to_owned());
    lines.push("end".to_owned());
    lines.push("puts response.code".to_owned());
    lines.push("puts response.body".to_owned());
    lines.join("\n")
}

fn request_constructor(method: &str) -> String {
    match method.to_ascii_uppercase().as_str() {
        "GET" => "Net::HTTP::Get.new(uri)".to_owned(),
        "POST" => "Net::HTTP::Post.new(uri)".to_owned(),
        "PUT" => "Net::HTTP::Put.new(uri)".to_owned(),
        "PATCH" => "Net::HTTP::Patch.new(uri)".to_owned(),
        "DELETE" => "Net::HTTP::Delete.new(uri)".to_owned(),
        "HEAD" => "Net::HTTP::Head.new(uri)".to_owned(),
        "OPTIONS" => "Net::HTTP::Options.new(uri)".to_owned(),
        _ => format!(
            "Net::HTTPGenericRequest.new({}, true, true, uri)",
            string(method)
        ),
    }
}

fn string(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '#' => out.push_str("\\#"),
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
