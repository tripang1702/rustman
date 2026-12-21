use super::{Prepared, PreparedBody, PreparedValue, disposition_name, form_urlencoded};

const BOUNDARY: &str = "----RustmanBoundary";

pub(super) fn generate(req: &Prepared) -> String {
    let multipart = req.body.is_multipart();
    let mut lines = Vec::new();
    if let Some(note) = &req.auth_note {
        lines.push(format!("// {note}"));
    }
    lines.push("import java.net.URI;".to_owned());
    lines.push("import java.net.http.HttpClient;".to_owned());
    lines.push("import java.net.http.HttpRequest;".to_owned());
    lines.push("import java.net.http.HttpResponse;".to_owned());
    if multipart {
        lines.push("import java.io.ByteArrayOutputStream;".to_owned());
        lines.push("import java.nio.charset.StandardCharsets;".to_owned());
        lines.push("import java.nio.file.Files;".to_owned());
        lines.push("import java.nio.file.Path;".to_owned());
    }
    lines.push(String::new());
    lines.push("public class Main {".to_owned());
    lines.push("    public static void main(String[] args) throws Exception {".to_owned());
    lines.push("        HttpClient client = HttpClient.newHttpClient();".to_owned());
    let body = body_setup(req, &mut lines);
    lines.push("        HttpRequest request = HttpRequest.newBuilder()".to_owned());
    lines.push(format!(
        "            .uri(URI.create({}))",
        string(&req.url)
    ));
    let headers = req.manual_headers();
    for (name, value) in &headers {
        lines.push(format!(
            "            .header({}, {})",
            string(name),
            string(value)
        ));
    }
    if multipart {
        lines.push(format!(
            "            .header(\"Content-Type\", \"multipart/form-data; boundary={BOUNDARY}\")"
        ));
    }
    lines.push(format!(
        "            .method({}, {})",
        string(req.method),
        body
    ));
    lines.push("            .build();".to_owned());
    lines.push(
        "        HttpResponse<String> response = client.send(request, HttpResponse.BodyHandlers.ofString());"
            .to_owned(),
    );
    lines.push("        System.out.println(response.statusCode());".to_owned());
    lines.push("        System.out.println(response.body());".to_owned());
    lines.push("    }".to_owned());
    lines.push("}".to_owned());
    lines.join("\n")
}

fn body_setup(req: &Prepared, lines: &mut Vec<String>) -> String {
    match &req.body {
        PreparedBody::None => "HttpRequest.BodyPublishers.noBody()".to_owned(),
        PreparedBody::Raw(text) => {
            format!("HttpRequest.BodyPublishers.ofString({})", string(text))
        }
        PreparedBody::Form {
            multipart: false,
            fields,
        } => {
            let encoded = form_urlencoded(fields);
            format!("HttpRequest.BodyPublishers.ofString({})", string(&encoded))
        }
        PreparedBody::Form {
            multipart: true,
            fields,
        } => {
            lines.push(
                "        ByteArrayOutputStream form = new ByteArrayOutputStream();".to_owned(),
            );
            for field in fields {
                match &field.value {
                    PreparedValue::Text(value) => {
                        let piece = format!(
                            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{value}\r\n",
                            disposition_name(&field.name)
                        );
                        lines.push(format!(
                            "        form.write({}.getBytes(StandardCharsets.UTF_8));",
                            string(&piece)
                        ));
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
                        lines.push(format!(
                            "        form.write({}.getBytes(StandardCharsets.UTF_8));",
                            string(&header)
                        ));
                        lines.push(format!(
                            "        form.write(Files.readAllBytes(Path.of({})));",
                            string(path)
                        ));
                        lines.push(
                            "        form.write(\"\\r\\n\".getBytes(StandardCharsets.UTF_8));"
                                .to_owned(),
                        );
                    }
                }
            }
            let closing = format!("--{BOUNDARY}--\r\n");
            lines.push(format!(
                "        form.write({}.getBytes(StandardCharsets.UTF_8));",
                string(&closing)
            ));
            "HttpRequest.BodyPublishers.ofByteArray(form.toByteArray())".to_owned()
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
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ch if ch.is_control() && u32::from(ch) <= 0xff => {
                out.push_str(&format!("\\{:03o}", u32::from(ch)));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
