//! Standalone HTML API documentation for collections.
//!
//! The output is one self-contained file: embedded CSS, server-rendered
//! sections and the same sanitized content as inline JSON for the search box.
//! Environment variable values, auth credentials, credential headers, URL
//! passwords and credential query values never enter the document.

use std::fmt::Write as _;

use rustman_core::domain::collection::{SavedRequest, SavedRequestSnapshot};
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::group::{ImportedCollection, ImportedGroup};
use rustman_core::domain::request::{AuthType, BodyType, FormFieldType};
use rustman_core::secrets::{is_credential_name, is_secret_value, redact_url};
use serde::Serialize;

/// What the docs generator writes and what it may list.
#[derive(Debug, Clone, Default)]
pub struct DocsOptions {
    /// Page title; an empty title falls back to "API Documentation".
    pub title: String,
    /// Environment names and variable names are listed; values are never
    /// read, let alone written.
    pub environments: Vec<AppEnvironment>,
}

/// Generates a standalone HTML document for `collections`.
pub fn generate_docs(collections: &[ImportedCollection], options: &DocsOptions) -> String {
    let title = if options.title.trim().is_empty() {
        "API Documentation".to_owned()
    } else {
        options.title.trim().to_owned()
    };
    // Indexes must be unique across the whole document, so number requests
    // while building the serializable tree.
    let mut counter = IndexCounter::default();
    let doc = Doc {
        title,
        environments: options
            .environments
            .iter()
            .map(|env| DocEnvironment {
                name: env.name.clone(),
                variables: variable_names(env.variables.iter().map(|v| v.key.as_str())),
            })
            .collect(),
        collections: collections
            .iter()
            .map(|collection| collection_doc(collection, &mut counter))
            .collect(),
    };
    render(&doc)
}

#[derive(Default)]
struct IndexCounter {
    request: usize,
}

#[derive(Debug, Clone, Serialize)]
struct Doc {
    title: String,
    environments: Vec<DocEnvironment>,
    collections: Vec<DocCollection>,
}

#[derive(Debug, Clone, Serialize)]
struct DocEnvironment {
    name: String,
    variables: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct DocCollection {
    id: String,
    name: String,
    description: String,
    variables: Vec<String>,
    groups: Vec<DocGroup>,
    requests: Vec<DocRequest>,
}

#[derive(Debug, Clone, Serialize)]
struct DocGroup {
    id: String,
    name: String,
    description: String,
    variables: Vec<String>,
    auth: Option<String>,
    groups: Vec<DocGroup>,
    requests: Vec<DocRequest>,
}

#[derive(Debug, Clone, Serialize)]
struct DocRequest {
    index: usize,
    id: String,
    name: String,
    description: String,
    method: String,
    url: String,
    headers: Vec<DocPair>,
    params: Vec<DocPair>,
    body_type: String,
    body: Option<String>,
    form: Vec<DocPair>,
    graphql_variables: Option<String>,
    auth: String,
    variables: Vec<String>,
    tags: Vec<String>,
    examples: Vec<DocExample>,
}

#[derive(Debug, Clone, Serialize)]
struct DocPair {
    name: String,
    value: String,
}

#[derive(Debug, Clone, Serialize)]
struct DocExample {
    name: String,
    status: u16,
    status_text: String,
    headers: Vec<DocPair>,
    body: Option<String>,
    body_is_binary: bool,
    size: usize,
}

fn collection_doc(collection: &ImportedCollection, counter: &mut IndexCounter) -> DocCollection {
    let meta = &collection.collection;
    DocCollection {
        id: meta.id.clone(),
        name: meta.name.clone(),
        description: meta.description.clone(),
        variables: variable_names(meta.variables.iter().map(|v| v.key.as_str())),
        groups: collection
            .groups
            .iter()
            .map(|group| group_doc(group, counter))
            .collect(),
        requests: collection
            .requests
            .iter()
            .map(|request| request_doc(request, counter))
            .collect(),
    }
}

fn group_doc(group: &ImportedGroup, counter: &mut IndexCounter) -> DocGroup {
    DocGroup {
        id: group.id.clone(),
        name: group.name.clone(),
        description: group.description.clone(),
        variables: variable_names(group.variables.iter().map(|v| v.key.as_str())),
        auth: group
            .auth
            .as_ref()
            .map(|auth| describe_auth(&auth.auth_type, &auth.api_key_name)),
        groups: group
            .groups
            .iter()
            .map(|child| group_doc(child, counter))
            .collect(),
        requests: group
            .requests
            .iter()
            .map(|request| request_doc(request, counter))
            .collect(),
    }
}

fn variable_names<'a>(keys: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for key in keys {
        let key = key.trim();
        if !key.is_empty() && seen.insert(key.to_owned()) {
            out.push(key.to_owned());
        }
    }
    out
}

fn request_doc(request: &SavedRequest, counter: &mut IndexCounter) -> DocRequest {
    let index = counter.request;
    counter.request += 1;
    let snapshot = SavedRequestSnapshot::from(request);
    request_doc_from_parts(
        index,
        &request.id,
        &request.name,
        &request.description,
        &request.body_type,
        &request.form_data_fields,
        &request.tags,
        &snapshot,
        &request.examples,
    )
}

#[allow(clippy::too_many_arguments)]
fn request_doc_from_parts(
    index: usize,
    id: &str,
    name: &str,
    description: &str,
    body_type: &BodyType,
    form_fields: &[rustman_core::domain::request::FormField],
    tags: &[String],
    snapshot: &SavedRequestSnapshot,
    examples: &[rustman_core::domain::collection::ResponseExample],
) -> DocRequest {
    let headers = snapshot
        .headers
        .iter()
        .filter(|row| row.enabled && !row.is_blank())
        .map(|row| DocPair {
            name: row.key.clone(),
            value: masked_value(&row.key, &row.value),
        })
        .collect();
    let params = snapshot
        .params
        .iter()
        .filter(|row| row.enabled && !row.is_blank())
        .map(|row| DocPair {
            name: row.key.clone(),
            value: masked_value(&row.key, &row.value),
        })
        .collect();
    let non_empty = |text: &str| (!text.is_empty()).then(|| text.to_owned());
    let form_pairs = |multipart: bool| -> Vec<DocPair> {
        form_fields
            .iter()
            .filter(|field| field.enabled && !field.key.trim().is_empty())
            .map(|field| DocPair {
                name: field.key.clone(),
                value: if multipart && field.field_type == FormFieldType::File {
                    field
                        .file_name
                        .clone()
                        .map_or_else(|| "[file]".to_owned(), |name| format!("[file: {name}]"))
                } else {
                    masked_value(&field.key, &field.value)
                },
            })
            .collect()
    };
    let (body_type_label, body, form, graphql_variables) = match *body_type {
        BodyType::None => ("none", None, Vec::new(), None),
        BodyType::Json => ("json", non_empty(&snapshot.body), Vec::new(), None),
        BodyType::Xml => ("xml", non_empty(&snapshot.body), Vec::new(), None),
        BodyType::Text => ("text", non_empty(&snapshot.body), Vec::new(), None),
        BodyType::FormData => ("form", None, form_pairs(true), None),
        BodyType::FormUrlEncoded => ("form-urlencoded", None, form_pairs(false), None),
        BodyType::GraphQL => (
            "graphql",
            non_empty(&snapshot.body),
            Vec::new(),
            (!snapshot.graphql_variables.trim().is_empty())
                .then(|| snapshot.graphql_variables.clone()),
        ),
    };
    let examples = examples
        .iter()
        .map(|example| DocExample {
            name: example.name.clone(),
            status: example.response.status,
            status_text: example.response.status_text.clone(),
            headers: example
                .response
                .headers
                .iter()
                .map(|(name, value)| DocPair {
                    name: name.clone(),
                    value: masked_value(name, value),
                })
                .collect(),
            body: (!example.response.body_is_binary && !example.response.body.is_empty())
                .then(|| example.response.body.clone()),
            body_is_binary: example.response.body_is_binary,
            size: example.response.size,
        })
        .collect();
    DocRequest {
        index,
        id: id.to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
        method: snapshot.method.as_str().to_owned(),
        url: redact_url(&snapshot.url),
        headers,
        params,
        body_type: body_type_label.to_owned(),
        body,
        form,
        graphql_variables,
        auth: describe_auth(&snapshot.auth_type, &snapshot.api_key_name),
        variables: variable_names(snapshot.request_vars.iter().map(|v| v.key.as_str())),
        tags: tags.to_vec(),
        examples,
    }
}

fn masked_value(name: &str, value: &str) -> String {
    if is_credential_name(name) && is_secret_value(value) {
        "***".to_owned()
    } else {
        value.to_owned()
    }
}

fn describe_auth(kind: &AuthType, api_key_name: &str) -> String {
    match kind {
        AuthType::None => "No authentication".to_owned(),
        AuthType::Inherit => "Inherited from collection or folder".to_owned(),
        AuthType::Basic => "Basic authentication".to_owned(),
        AuthType::Bearer => "Bearer token".to_owned(),
        AuthType::ApiKey => {
            let name = api_key_name.trim();
            if name.is_empty() {
                "API key".to_owned()
            } else {
                format!("API key ({name})")
            }
        }
        AuthType::JwtUser => "JWT authentication".to_owned(),
        AuthType::Cookie => "Cookie authentication".to_owned(),
        AuthType::Wsse => "WSSE UsernameToken".to_owned(),
        AuthType::OAuth2 => "OAuth 2.0".to_owned(),
        AuthType::AwsV4 => "AWS Signature Version 4".to_owned(),
        AuthType::Digest => "Digest authentication".to_owned(),
        AuthType::Ntlm => "NTLM authentication".to_owned(),
    }
}

fn render(doc: &Doc) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{}</title>\n<style>{CSS}</style>\n</head>\n<body>\n<header class=\"top\">\n\
         <h1>{}</h1>\n",
        escape_html(&doc.title),
        escape_html(&doc.title)
    );
    let request_count = count_requests(&doc.collections);
    let _ = write!(
        out,
        "<p class=\"meta\">{} collection{} &middot; {} request{} &middot; environment values are never included</p>\n\
         <input id=\"search\" type=\"search\" placeholder=\"Search requests…\" autocomplete=\"off\" aria-label=\"Search requests\">\n\
         <p id=\"search-count\" class=\"meta\" aria-live=\"polite\"></p>\n</header>\n<main>\n",
        doc.collections.len(),
        if doc.collections.len() == 1 { "" } else { "s" },
        request_count,
        if request_count == 1 { "" } else { "s" },
    );
    if !doc.environments.is_empty() {
        out.push_str(
            "<section class=\"environments\">\n<h2>Environments</h2>\n<div class=\"env-grid\">\n",
        );
        for env in &doc.environments {
            let _ = write!(
                out,
                "<div class=\"env\"><h3>{}</h3>",
                escape_html(&env.name)
            );
            if env.variables.is_empty() {
                out.push_str("<p class=\"muted\">No variables</p>");
            } else {
                out.push_str("<ul class=\"vars\">");
                for variable in &env.variables {
                    let _ = write!(out, "<li><code>{}</code></li>", escape_html(variable));
                }
                out.push_str("</ul>");
            }
            out.push_str("</div>\n");
        }
        out.push_str("</div>\n</section>\n");
    }
    for collection in &doc.collections {
        out.push_str("<section class=\"collection\" data-collection>\n");
        let _ = writeln!(out, "<h2>{}</h2>", escape_html(&collection.name));
        if !collection.description.trim().is_empty() {
            let _ = writeln!(
                out,
                "<p class=\"description\">{}</p>",
                escape_html(&collection.description)
            );
        }
        render_variables(&mut out, &collection.variables);
        for group in &collection.groups {
            render_group(&mut out, group, 3);
        }
        for request in &collection.requests {
            render_request(&mut out, request);
        }
        out.push_str("</section>\n");
    }
    out.push_str("<p id=\"empty-search\" class=\"muted hidden\">No requests match this search.</p>\n</main>\n");
    out.push_str("<script id=\"docs-data\" type=\"application/json\">");
    out.push_str(&inline_json(doc));
    out.push_str("</script>\n<script>\n");
    out.push_str(SEARCH_JS);
    out.push_str("</script>\n</body>\n</html>\n");
    out
}

fn count_requests(collections: &[DocCollection]) -> usize {
    fn in_group(group: &DocGroup) -> usize {
        group.requests.len() + group.groups.iter().map(in_group).sum::<usize>()
    }
    collections
        .iter()
        .map(|collection| {
            collection.requests.len() + collection.groups.iter().map(in_group).sum::<usize>()
        })
        .sum()
}

fn render_variables(out: &mut String, variables: &[String]) {
    if variables.is_empty() {
        return;
    }
    out.push_str("<p class=\"variables\"><span class=\"label\">Variables</span>");
    for variable in variables {
        let _ = write!(out, "<code>{}</code>", escape_html(variable));
    }
    out.push_str("</p>\n");
}

fn render_group(out: &mut String, group: &DocGroup, depth: usize) {
    let heading = format!("h{}", depth.min(5));
    let _ = writeln!(out, "<section class=\"folder\" data-group>");
    let _ = writeln!(out, "<{heading}>{}</{heading}>", escape_html(&group.name));
    if !group.description.trim().is_empty() {
        let _ = writeln!(
            out,
            "<p class=\"description\">{}</p>",
            escape_html(&group.description)
        );
    }
    if let Some(auth) = &group.auth {
        let _ = writeln!(
            out,
            "<p class=\"auth\"><span class=\"label\">Auth</span>{}</p>",
            escape_html(auth)
        );
    }
    render_variables(out, &group.variables);
    for child in &group.groups {
        render_group(out, child, depth + 1);
    }
    for request in &group.requests {
        render_request(out, request);
    }
    out.push_str("</section>\n");
}

fn render_request(out: &mut String, request: &DocRequest) {
    let _ = writeln!(
        out,
        "<article class=\"request\" data-request-index=\"{}\" data-request-id=\"{}\" id=\"request-{}\">",
        request.index,
        escape_html(&request.id),
        request.index
    );
    let _ = writeln!(
        out,
        "<div class=\"request-head\"><span class=\"method method-{}\">{}</span><h4>{}</h4></div>",
        escape_attr(&request.method.to_ascii_lowercase()),
        escape_html(&request.method),
        escape_html(&request.name)
    );
    let _ = writeln!(
        out,
        "<div class=\"request-line\"><span class=\"method method-{}\">{}</span><code class=\"url\">{}</code></div>",
        escape_attr(&request.method.to_ascii_lowercase()),
        escape_html(&request.method),
        escape_html(&request.url)
    );
    if !request.description.trim().is_empty() {
        let _ = writeln!(
            out,
            "<p class=\"description\">{}</p>",
            escape_html(&request.description)
        );
    }
    if !request.tags.is_empty() {
        out.push_str("<p class=\"tags\">");
        for tag in &request.tags {
            let _ = write!(out, "<span class=\"tag\">{}</span>", escape_html(tag));
        }
        out.push_str("</p>\n");
    }
    let _ = writeln!(
        out,
        "<p class=\"auth\"><span class=\"label\">Auth</span>{}</p>",
        escape_html(&request.auth)
    );
    render_variables(out, &request.variables);
    render_pairs(out, "Headers", &request.headers);
    render_pairs(out, "Query params", &request.params);
    if matches!(request.body_type.as_str(), "form" | "form-urlencoded") {
        let label = if request.body_type == "form-urlencoded" {
            "Form URL encoded body"
        } else {
            "Form body"
        };
        render_pairs(out, label, &request.form);
    } else if let Some(body) = &request.body {
        let label = if request.body_type == "graphql" {
            "GraphQL query"
        } else if request.body_type == "xml" {
            "Body (XML)"
        } else {
            "Body"
        };
        let _ = writeln!(
            out,
            "<div class=\"block\"><div class=\"label\">{label}</div><pre>{}</pre></div>",
            escape_html(body)
        );
        if let Some(variables) = &request.graphql_variables {
            let _ = writeln!(
                out,
                "<div class=\"block\"><div class=\"label\">GraphQL variables</div><pre>{}</pre></div>",
                escape_html(variables)
            );
        }
    }
    for example in &request.examples {
        render_example(out, example);
    }
    out.push_str("</article>\n");
}

fn render_pairs(out: &mut String, label: &str, pairs: &[DocPair]) {
    if pairs.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "<div class=\"block\"><div class=\"label\">{}</div><table class=\"pairs\"><tbody>",
        escape_html(label)
    );
    for pair in pairs {
        let _ = writeln!(
            out,
            "<tr><th>{}</th><td><code>{}</code></td></tr>",
            escape_html(&pair.name),
            escape_html(&pair.value)
        );
    }
    out.push_str("</tbody></table></div>\n");
}

fn render_example(out: &mut String, example: &DocExample) {
    let mut summary = format!("{} {}", example.status, example.status_text);
    if example.status_text.is_empty() {
        summary = example.status.to_string();
    }
    let _ = writeln!(
        out,
        "<details class=\"example\"><summary><span class=\"status\">{}</span> {}</summary>",
        escape_html(&summary),
        escape_html(&example.name)
    );
    render_pairs(out, "Response headers", &example.headers);
    if example.body_is_binary {
        let _ = writeln!(
            out,
            "<p class=\"muted\">Binary response ({} bytes)</p>",
            example.size
        );
    } else if let Some(body) = &example.body {
        let _ = writeln!(
            out,
            "<div class=\"block\"><div class=\"label\">Response body</div><pre>{}</pre></div>",
            escape_html(body)
        );
    }
    out.push_str("</details>\n");
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_attr(text: &str) -> String {
    escape_html(text)
}

fn inline_json(doc: &Doc) -> String {
    let json = serde_json::to_string(doc).unwrap_or_else(|_| "{}".to_owned());
    let mut out = String::with_capacity(json.len());
    for ch in json.chars() {
        match ch {
            '&' => out.push_str("\\u0026"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    out
}

const CSS: &str = r#"
:root{color-scheme:light dark;--bg:#f7f7f5;--panel:#ffffff;--text:#1e1e1c;--muted:#6b6b66;--border:#deded8;--accent:#2d6cdf;--code:#f0f0ec;--get:#1d7a46;--post:#b86b00;--put:#2d6cdf;--patch:#7a4bd1;--delete:#c23b3b;--other:#555}
@media(prefers-color-scheme:dark){:root{--bg:#171716;--panel:#212120;--text:#ecece8;--muted:#a5a59e;--border:#383835;--accent:#78a7f5;--code:#2b2b29;--get:#5cc98b;--post:#e7a34b;--put:#78a7f5;--patch:#b693f2;--delete:#ef7b7b;--other:#bbb}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--text);font:15px/1.55 -apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif}
.top{padding:32px 40px 20px;border-bottom:1px solid var(--border);background:var(--panel);position:sticky;top:0;z-index:2}
.top h1{margin:0 0 6px;font-size:26px;letter-spacing:-.02em}.meta{margin:4px 0;color:var(--muted);font-size:13px}
#search{width:100%;max-width:560px;margin-top:14px;padding:10px 12px;border:1px solid var(--border);border-radius:7px;background:var(--bg);color:var(--text);font:inherit}
main{max-width:1040px;margin:0 auto;padding:28px 40px 80px}
section.collection{margin:0 0 34px}section.folder{margin:18px 0 18px 8px;padding-left:16px;border-left:2px solid var(--border)}
h2{margin:0 0 8px;font-size:21px}h3,h4,h5,h6{margin:0 0 8px}h4{font-size:16px;margin:0}
.description{margin:4px 0 12px;color:var(--muted)}.muted{color:var(--muted)}.hidden{display:none!important}
.environments{margin-bottom:30px}.env-grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(220px,1fr));gap:12px}
.env{padding:14px;border:1px solid var(--border);border-radius:8px;background:var(--panel)}.env h3{margin:0 0 8px;font-size:15px}
.vars{margin:0;padding-left:18px}.variables,.tags,.auth{margin:6px 0;font-size:13px;color:var(--muted)}
.label{display:inline-block;min-width:78px;margin-right:8px;color:var(--muted);font-size:11px;font-weight:600;letter-spacing:.04em;text-transform:uppercase}
.variables code,.tag{display:inline-block;margin:0 4px 4px 0;padding:2px 7px;border-radius:5px;background:var(--code);font-size:12px}
.tag{padding:2px 8px;color:var(--muted)}
article.request{margin:14px 0;padding:16px 18px;border:1px solid var(--border);border-radius:9px;background:var(--panel)}
.request-head{display:flex;align-items:center;gap:10px}.request-line{display:flex;align-items:baseline;gap:10px;margin:10px 0;overflow-wrap:anywhere}
.method{font:600 11px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace;letter-spacing:.04em}.method-get{color:var(--get)}.method-post{color:var(--post)}.method-put{color:var(--put)}.method-patch{color:var(--patch)}.method-delete{color:var(--delete)}.method-head,.method-options{color:var(--other)}
.url{font:13px/1.5 ui-monospace,SFMono-Regular,Menlo,monospace;color:var(--text)}
.block{margin:10px 0}.block .label{display:block;margin-bottom:4px}.block pre{margin:0;padding:10px 12px;overflow:auto;border-radius:6px;background:var(--code);font:12px/1.5 ui-monospace,SFMono-Regular,Menlo,monospace;white-space:pre-wrap;overflow-wrap:anywhere}
table.pairs{width:100%;border-collapse:collapse;font-size:13px}table.pairs th{width:32%;padding:5px 8px;text-align:left;vertical-align:top;color:var(--muted);font-weight:500;border-bottom:1px solid var(--border)}
table.pairs td{padding:5px 8px;border-bottom:1px solid var(--border);overflow-wrap:anywhere}table.pairs tr:last-child th,table.pairs tr:last-child td{border-bottom:none}
details.example{margin-top:12px;padding:10px 12px;border:1px dashed var(--border);border-radius:7px}details.example summary{cursor:pointer;font-size:13px}
.status{font:600 12px/1.4 ui-monospace,SFMono-Regular,Menlo,monospace;color:var(--get)}
label.v{display:block}
"#;

const SEARCH_JS: &str = r#"
(() => {
  const input = document.getElementById('search');
  const count = document.getElementById('search-count');
  const empty = document.getElementById('empty-search');
  const dataNode = document.getElementById('docs-data');
  if (!input || !dataNode) return;
  let data;
  try { data = JSON.parse(dataNode.textContent || '{}'); } catch (_) { return; }
  const entries = [];
  const addRequest = (request) => {
    const parts = [request.name, request.method, request.url, request.description, request.auth,
      request.body || '', request.graphql_variables || ''];
    for (const row of request.headers || []) parts.push(row.name + ': ' + row.value);
    for (const row of request.params || []) parts.push(row.name + '=' + row.value);
    for (const row of request.form || []) parts.push(row.name + '=' + row.value);
    for (const name of request.variables || []) parts.push(name);
    for (const tag of request.tags || []) parts.push(tag);
    for (const example of request.examples || []) {
      parts.push(example.name, String(example.status), example.status_text || '', example.body || '');
      for (const row of example.headers || []) parts.push(row.name + ': ' + row.value);
    }
    entries.push({ index: request.index, text: parts.join('\n').toLowerCase() });
  };
  const walkGroup = (group) => {
    for (const request of group.requests || []) addRequest(request);
    for (const child of group.groups || []) walkGroup(child);
  };
  for (const collection of data.collections || []) {
    for (const request of collection.requests || []) addRequest(request);
    for (const group of collection.groups || []) walkGroup(group);
  }
  const cards = new Map();
  for (const card of document.querySelectorAll('[data-request-index]')) {
    cards.set(Number(card.getAttribute('data-request-index')), card);
  }
  const total = entries.length;
  const apply = () => {
    const query = input.value.trim().toLowerCase();
    let shown = 0;
    for (const entry of entries) {
      const card = cards.get(entry.index);
      if (!card) continue;
      const match = !query || entry.text.includes(query);
      card.classList.toggle('hidden', !match);
      if (match) shown++;
    }
    for (const section of document.querySelectorAll('section.collection, section.folder')) {
      const any = Array.from(section.querySelectorAll('article.request')).some((card) => !card.classList.contains('hidden'));
      section.classList.toggle('hidden', !any);
    }
    if (empty) empty.classList.toggle('hidden', shown !== 0 || total === 0);
    if (count) count.textContent = query ? (shown + ' of ' + total + ' requests') : '';
  };
  input.addEventListener('input', apply);
  document.addEventListener('keydown', (event) => {
    if (event.key === '/' && document.activeElement !== input) {
      event.preventDefault();
      input.focus();
    }
  });
})();
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use rustman_core::domain::collection::{Collection, ExampleResponse, ResponseExample};
    use rustman_core::domain::environment::EnvVariable;
    use rustman_core::domain::request::{FormField, FormFieldType, HttpMethod, KeyValue};

    fn pair(id: &str, key: &str, value: &str) -> KeyValue {
        KeyValue {
            id: id.into(),
            key: key.into(),
            value: value.into(),
            enabled: true,
        }
    }

    fn sample() -> (Vec<ImportedCollection>, Vec<AppEnvironment>) {
        let mut collection = Collection::new("Pet Store".into());
        collection.description = "Everything about pets <3".into();
        collection.variables = vec![EnvVariable::new(
            "collection_key".into(),
            "collection-secret".into(),
        )];
        let mut request = SavedRequest::new_in(collection.id.clone(), "List pets".into());
        request.description = "Returns all pets".into();
        request.method = HttpMethod::Get;
        request.url =
            "https://user:hunter2@api.example.com/pets?api_key=query-secret&limit=10".into();
        request.headers = vec![
            pair("h1", "Authorization", "Bearer literal-token"),
            pair("h2", "X-Api-Key", "key-secret"),
            pair("h3", "Accept", "application/json"),
        ];
        request.examples.push(ResponseExample::new(
            "Happy path".into(),
            SavedRequestSnapshot::from(&request),
            ExampleResponse {
                status: 200,
                status_text: "OK".into(),
                headers: vec![
                    ("Set-Cookie".into(), "sid=cookie-secret".into()),
                    ("Content-Type".into(), "application/json".into()),
                ],
                body: "{\"pets\":[]}".into(),
                body_is_binary: false,
                size: 11,
            },
        ));
        let mut group = ImportedGroup {
            id: "g1".into(),
            parent_id: collection.id.clone(),
            parent_is_collection: true,
            name: "Admin".into(),
            description: "Admin operations".into(),
            sort_order: 0,
            requests: Vec::new(),
            groups: Vec::new(),
            variables: Vec::new(),
            auth: None,
            tags: Vec::new(),
            scripts: Default::default(),
        };
        let mut form_req = SavedRequest::new_in_group(
            collection.id.clone(),
            Some("g1".into()),
            "Upload".into(),
            0,
        );
        form_req.body_type = BodyType::FormData;
        let field = |id: &str, key: &str, value: &str| FormField {
            id: id.into(),
            key: key.into(),
            value: value.into(),
            field_type: FormFieldType::Text,
            enabled: true,
            file_name: None,
            file_data: None,
            mime_type: None,
        };
        form_req.form_data_fields = vec![field("f1", "password", "form-secret")];
        group.requests.push(form_req);
        let mut encoded_req =
            SavedRequest::new_in_group(collection.id.clone(), Some("g1".into()), "Login".into(), 1);
        encoded_req.body_type = BodyType::FormUrlEncoded;
        encoded_req.form_data_fields = vec![field("f2", "user", "rustman")];
        group.requests.push(encoded_req);
        let mut xml_req =
            SavedRequest::new_in_group(collection.id.clone(), Some("g1".into()), "Order".into(), 2);
        xml_req.body_type = BodyType::Xml;
        xml_req.body = "<order><id>1</id></order>".into();
        group.requests.push(xml_req);
        let ic = ImportedCollection {
            collection,
            requests: vec![request],
            groups: vec![group],
        };
        let envs = vec![AppEnvironment {
            id: "e1".into(),
            name: "Production".into(),
            variables: vec![EnvVariable::new(
                "base_url".into(),
                "https://env-secret.example".into(),
            )],
            is_active: true,
            color: None,
            parent_id: None,
        }];
        (vec![ic], envs)
    }

    #[test]
    fn docs_include_descriptions_examples_and_env_names() {
        let (collections, envs) = sample();
        let html = generate_docs(
            &collections,
            &DocsOptions {
                title: "Pet API Docs".into(),
                environments: envs,
            },
        );
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("Pet API Docs"));
        assert!(html.contains("Everything about pets &lt;3"));
        assert!(html.contains("Admin operations"));
        assert!(html.contains("Returns all pets"));
        assert!(html.contains("Happy path"));
        assert!(html.contains("200 OK"));
        assert!(html.contains("{\"pets\":[]}") || html.contains("{&quot;pets&quot;:[]}"));
        assert!(html.contains("Production"));
        assert!(html.contains("base_url"));
        assert!(html.contains("Form URL encoded body"));
        assert!(html.contains("Body (XML)"));
        assert!(html.contains("id=\"docs-data\""));
    }

    #[test]
    fn docs_never_contain_secret_values() {
        let (collections, envs) = sample();
        let html = generate_docs(
            &collections,
            &DocsOptions {
                title: "Docs".into(),
                environments: envs,
            },
        );
        for secret in [
            "hunter2",
            "query-secret",
            "literal-token",
            "key-secret",
            "cookie-secret",
            "form-secret",
            "collection-secret",
            "env-secret",
        ] {
            assert!(!html.contains(secret), "docs leaked {secret:?}");
        }
        assert!(html.contains("***"));
        assert!(html.contains("collection_key"));
    }

    #[test]
    fn hostile_text_cannot_break_out_of_the_inline_json_or_html() {
        let mut collection = Collection::new("</script><script>alert(1)</script>".into());
        collection.description = "\"quoted\" & <b>bold</b>".into();
        let mut request = SavedRequest::new_in(collection.id.clone(), "</title><img src=x>".into());
        request.url = "https://example.com/?q=</script>".into();
        request.body_type = BodyType::Json;
        request.body = "</script><script>alert(2)</script>".into();
        let ic = ImportedCollection {
            collection,
            requests: vec![request],
            groups: Vec::new(),
        };
        let html = generate_docs(
            &[ic],
            &DocsOptions {
                title: "</title><script>alert(0)</script>".into(),
                environments: Vec::new(),
            },
        );
        assert!(!html.contains("</script><script>alert"));
        assert!(html.contains("&lt;/script&gt;&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("\\u003c/script\\u003e"));
        // The inline JSON still parses to the original text.
        let start = html
            .find("<script id=\"docs-data\" type=\"application/json\">")
            .unwrap()
            + "<script id=\"docs-data\" type=\"application/json\">".len();
        let end = html[start..].find("</script>").unwrap() + start;
        let data: serde_json::Value = serde_json::from_str(&html[start..end]).unwrap();
        assert_eq!(
            data["collections"][0]["name"],
            "</script><script>alert(1)</script>"
        );
    }

    #[test]
    fn sample_collection_renders_binary_examples_without_dumping_bytes() {
        let mut collection = rustman_testkit::sample_collection();
        collection.requests[0].examples = vec![ResponseExample {
            id: "ex1".into(),
            name: "Image".into(),
            request: SavedRequestSnapshot::default(),
            response: ExampleResponse {
                status: 200,
                status_text: "OK".into(),
                headers: Vec::new(),
                body: String::new(),
                body_is_binary: true,
                size: 1234,
            },
            created_at: 0,
        }];
        let html = generate_docs(&[collection], &DocsOptions::default());
        assert!(html.contains("Binary response (1234 bytes)"));
    }

    #[test]
    fn credentials_are_redacted_auth_is_described_and_empty_bodies_stay_out() {
        let mut collection = Collection::new("Shop".into());
        collection.description = "Shop docs".into();
        collection.variables = vec![EnvVariable::new(
            "collection_token".into(),
            "collection-secret".into(),
        )];
        let mut request = SavedRequest::new_in(collection.id.clone(), "Search".into());
        request.url = "https://user:hunter2@shop.example/items?api_key=query-secret&page=2".into();
        request.headers = vec![
            pair("h1", "Authorization", "Bearer literal-token"),
            pair("h2", "X-Api-Key", "{{api_key}}"),
            pair("h3", "X-Trace", "abc"),
        ];
        request.params = vec![pair("q1", "token", "param-secret"), pair("q2", "page", "2")];
        request.auth_type = AuthType::ApiKey;
        request.api_key_name = "X-Api-Key".into();
        request.request_vars = vec![EnvVariable::new(
            "request_token".into(),
            "request-secret".into(),
        )];
        request.body_type = BodyType::Json;
        request.body = String::new();
        request.examples.push(ResponseExample::new(
            "Empty".into(),
            SavedRequestSnapshot::from(&request),
            ExampleResponse {
                status: 204,
                status_text: "No Content".into(),
                headers: Vec::new(),
                body: String::new(),
                body_is_binary: false,
                size: 0,
            },
        ));
        let collection = ImportedCollection {
            collection,
            requests: vec![request],
            groups: Vec::new(),
        };

        let html = generate_docs(&[collection], &DocsOptions::default());

        assert!(
            html.contains("<title>API Documentation</title>"),
            "an empty title falls back"
        );
        assert!(html.contains("https://user:***@shop.example/items?api_key=***"));
        assert!(html.contains("API key (X-Api-Key)"));
        assert!(
            html.contains("{{api_key}}"),
            "a variable reference is not a secret"
        );
        assert!(html.contains("abc"));
        assert!(html.contains("collection_token"));
        assert!(html.contains("request_token"));
        assert!(html.contains("204 No Content"));
        assert!(html.contains("Empty"));
        assert!(
            !html.contains("Body</div>"),
            "an empty JSON body renders no block"
        );
        assert!(
            !html.contains("Response body"),
            "an empty example body renders no block"
        );
        for secret in [
            "hunter2",
            "query-secret",
            "literal-token",
            "param-secret",
            "collection-secret",
            "request-secret",
        ] {
            assert!(!html.contains(secret), "docs leaked {secret:?}");
        }
    }
}
