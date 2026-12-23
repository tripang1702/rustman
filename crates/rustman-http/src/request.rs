use base64::{Engine as _, engine::general_purpose};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::multipart::{Form, Part};
use reqwest::{Client, Method, RequestBuilder};
use rustman_core::domain::headers::Headers;
use rustman_core::domain::model::Auth;
use rustman_core::domain::request::{HttpMethod, graphql_body};
use rustman_core::domain::resolved::{FieldValue, ResolvedBody, ResolvedField, ResolvedRequest};
use rustman_core::url::encode_url;

use crate::auth::auth_header;
use crate::aws_v4;
use crate::error::SendError;
use crate::response::ACCEPTED_ENCODINGS;

/// A request ready to send.
pub(crate) struct Built {
    pub(crate) request: reqwest::Request,
    /// Whether it carries anything beyond its URL (headers, auth or a body)
    /// that a redirect to plain HTTP would expose.
    pub(crate) has_payload: bool,
}

/// Builds `request` for sending. With `encode` the URL is percent-encoded
/// first (Bruno's `encodeUrl`), before reqwest parses it.
pub(crate) fn build(
    client: &Client,
    request: ResolvedRequest<'_>,
    encode: bool,
    signing_time: Option<u64>,
) -> Result<Built, SendError> {
    let url = request.full_url();
    let url = if encode { encode_url(&url) } else { url };
    let ResolvedRequest {
        method,
        mut headers,
        auth,
        body,
        ..
    } = request;
    let has_payload =
        !headers.is_empty() || !matches!(&auth, Auth::None) || !matches!(body, ResolvedBody::None);
    if matches!(&body, ResolvedBody::Form(_)) {
        headers.retain(|name, value| !is_multipart_type(name, value));
    }
    let builder = client.request(reqwest_method(&method), url);
    let mut request = with_body(builder.headers(header_map(headers, &auth)?), body)?
        .build()
        .map_err(SendError::Transport)?;
    if let Auth::AwsV4(aws) = &auth {
        let now = signing_time.unwrap_or_else(current_unix_secs);
        aws_v4::sign(&mut request, aws, now).map_err(SendError::AwsV4)?;
    }
    Ok(Built {
        request,
        has_payload,
    })
}

/// A `Content-Type: multipart/…` row, which can't carry the boundary the
/// form is sent with.
fn is_multipart_type(name: &str, value: &str) -> bool {
    name.eq_ignore_ascii_case(CONTENT_TYPE.as_str())
        && value
            .trim_start()
            .get(..10)
            .is_some_and(|kind| kind.eq_ignore_ascii_case("multipart/"))
}

fn current_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn reqwest_method(method: &HttpMethod) -> Method {
    match method {
        HttpMethod::Get => Method::GET,
        HttpMethod::Post => Method::POST,
        HttpMethod::Put => Method::PUT,
        HttpMethod::Patch => Method::PATCH,
        HttpMethod::Delete => Method::DELETE,
        HttpMethod::Head => Method::HEAD,
        HttpMethod::Options => Method::OPTIONS,
    }
}

/// The header rows, then the auth header, which replaces any row with its
/// name, then the encodings Rustman decodes unless the rows name their own.
fn header_map(headers: Headers, auth: &Auth<String>) -> Result<HeaderMap, SendError> {
    let mut map = HeaderMap::with_capacity(headers.len() + 2);
    for (name, value) in headers {
        let name =
            HeaderName::from_bytes(name.as_bytes()).map_err(|_| SendError::HeaderName(name))?;
        let value = HeaderValue::try_from(value)
            .map_err(|_| SendError::HeaderValue(name.as_str().to_owned()))?;
        // Two rows with one name are two headers on the wire, as in curl.
        map.append(name, value);
    }
    if let Some((name, value)) = auth_header(auth)? {
        map.insert(name, value);
    }
    if !map.contains_key(ACCEPT_ENCODING) {
        map.insert(
            ACCEPT_ENCODING,
            HeaderValue::from_static(ACCEPTED_ENCODINGS),
        );
    }
    Ok(map)
}

fn with_body(builder: RequestBuilder, body: ResolvedBody<'_>) -> Result<RequestBuilder, SendError> {
    Ok(match body {
        ResolvedBody::None => builder,
        ResolvedBody::Json(text) | ResolvedBody::Xml(text) | ResolvedBody::Text(text)
            if text.is_empty() =>
        {
            builder
        }
        ResolvedBody::Json(text) | ResolvedBody::Xml(text) | ResolvedBody::Text(text) => {
            builder.body(text)
        }
        ResolvedBody::GraphQl {
            query, variables, ..
        } if query.trim().is_empty() && variables.trim().is_empty() => builder,
        ResolvedBody::GraphQl {
            query,
            variables,
            operation,
        } => {
            builder.body(graphql_body(&query, &variables, &operation).map_err(SendError::GraphQl)?)
        }
        ResolvedBody::Form(fields) => with_multipart(builder, fields)?,
        ResolvedBody::FormUrlEncoded(fields) => {
            let pairs: Vec<(&str, &str)> = fields
                .iter()
                .filter_map(|f| match &f.value {
                    FieldValue::Text(text) => Some((f.name.as_str(), text.as_str())),
                    FieldValue::File { .. } => None,
                })
                .collect();
            builder.form(&pairs)
        }
    })
}

/// A multipart/form-data body, files and all.
fn with_multipart(
    builder: RequestBuilder,
    fields: Vec<ResolvedField<'_>>,
) -> Result<RequestBuilder, SendError> {
    let mut form = Form::new();
    for ResolvedField { name, value } in fields {
        form = match value {
            FieldValue::Text(text) => form.text(name, text),
            FieldValue::File {
                file_name,
                data,
                mime_type,
            } => {
                let data = data.ok_or_else(|| SendError::MissingFile(name.clone()))?;
                form.part(name, file_part(data, file_name, mime_type)?)
            }
        };
    }
    Ok(builder.multipart(form))
}

fn file_part(
    data: &str,
    file_name: Option<&str>,
    mime_type: Option<&str>,
) -> Result<Part, SendError> {
    let part = Part::bytes(general_purpose::STANDARD.decode(data)?)
        .file_name(file_name.unwrap_or("file").to_owned());
    match mime_type {
        Some(mime) => part.mime_str(mime).map_err(SendError::Mime),
        None => Ok(part),
    }
}
