//! Code generators: a resolved request as a snippet in common languages.

mod csharp;
mod go;
mod har;
mod java;
mod javascript;
mod kotlin;
mod php;
mod python;
mod ruby;
mod rust_lang;
mod swift;

use std::fmt;

use rustman_core::domain::model::Auth;
use rustman_core::domain::request::{ApiKeyLocation, TokenPlacement, graphql_body};
use rustman_core::domain::resolved::{FieldValue, ResolvedBody, ResolvedRequest};

/// One output language for [`generate`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Target {
    Curl,
    #[default]
    Python,
    PythonHttpx,
    JavaScript,
    JavaScriptAxios,
    Go,
    Java,
    Rust,
    Php,
    Ruby,
    CSharp,
    Kotlin,
    Swift,
    Har,
}

impl Target {
    /// Every target, in menu order.
    pub const ALL: &'static [Target] = &[
        Self::Curl,
        Self::Python,
        Self::PythonHttpx,
        Self::JavaScript,
        Self::JavaScriptAxios,
        Self::Go,
        Self::Java,
        Self::Rust,
        Self::Php,
        Self::Ruby,
        Self::CSharp,
        Self::Kotlin,
        Self::Swift,
        Self::Har,
    ];

    /// What the dialog's picker shows.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Curl => "cURL",
            Self::Python => "Python (requests)",
            Self::PythonHttpx => "Python (httpx)",
            Self::JavaScript => "JavaScript (fetch)",
            Self::JavaScriptAxios => "JavaScript (axios)",
            Self::Go => "Go (net/http)",
            Self::Java => "Java (HttpClient)",
            Self::Rust => "Rust (reqwest)",
            Self::Php => "PHP (cURL)",
            Self::Ruby => "Ruby (Net::HTTP)",
            Self::CSharp => "C# (HttpClient)",
            Self::Kotlin => "Kotlin (OkHttp)",
            Self::Swift => "Swift (URLSession)",
            Self::Har => "HAR 1.2",
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// The request as a snippet for `target`. Only GraphQL variables that aren't
/// a JSON object can fail.
pub fn generate(request: &ResolvedRequest<'_>, target: Target) -> Result<String, String> {
    if target == Target::Curl {
        return crate::curl::export(request);
    }
    let prepared = Prepared::new(request)?;
    Ok(match target {
        Target::Curl => crate::curl::export(request)?,
        Target::Python => python::generate_requests(&prepared),
        Target::PythonHttpx => python::generate_httpx(&prepared),
        Target::JavaScript => javascript::generate_fetch(&prepared),
        Target::JavaScriptAxios => javascript::generate_axios(&prepared),
        Target::Go => go::generate(&prepared),
        Target::Java => java::generate(&prepared),
        Target::Rust => rust_lang::generate(&prepared),
        Target::Php => php::generate(&prepared),
        Target::Ruby => ruby::generate(&prepared),
        Target::CSharp => csharp::generate(&prepared),
        Target::Kotlin => kotlin::generate(&prepared),
        Target::Swift => swift::generate(&prepared),
        Target::Har => har::generate(&prepared),
    })
}

/// The parts every generator needs: URL with query and auth query values,
/// headers with the auth header applied, and the body as sent.
pub(crate) struct Prepared {
    pub(crate) method: &'static str,
    pub(crate) url: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: PreparedBody,
    pub(crate) query: Vec<(String, String)>,
    /// Schemes the generators can't sign themselves, named in a comment.
    pub(crate) auth_note: Option<String>,
}

pub(crate) enum PreparedBody {
    None,
    Raw(String),
    Form {
        multipart: bool,
        fields: Vec<PreparedField>,
    },
}

pub(crate) struct PreparedField {
    pub(crate) name: String,
    pub(crate) value: PreparedValue,
}

pub(crate) enum PreparedValue {
    Text(String),
    File {
        path: String,
        mime_type: Option<String>,
    },
}

impl Prepared {
    fn new(request: &ResolvedRequest<'_>) -> Result<Self, String> {
        let body = prepared_body(&request.body)?;
        let auth_header = request.auth.header();
        let mut headers = Vec::new();
        if let Some((name, value)) = auth_header.as_ref() {
            headers.push(((*name).to_owned(), value.clone()));
        }
        for (name, value) in request.headers.iter() {
            if auth_header
                .as_ref()
                .is_some_and(|(auth, _)| auth.eq_ignore_ascii_case(name))
            {
                continue;
            }
            headers.push((name.to_owned(), value.to_owned()));
        }
        let multipart = matches!(
            &body,
            PreparedBody::Form {
                multipart: true,
                ..
            }
        );
        if multipart {
            headers.retain(|(name, value)| {
                !(name.eq_ignore_ascii_case("content-type")
                    && value
                        .trim_start()
                        .get(..10)
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("multipart/")))
            });
        }
        Ok(Self {
            method: request.method.as_str(),
            url: request.full_url(),
            headers,
            body,
            query: resolved_query(request),
            auth_note: auth_note(&request.auth),
        })
    }

    pub(crate) fn has_header(&self, name: &str) -> bool {
        self.headers
            .iter()
            .any(|(header, _)| header.eq_ignore_ascii_case(name))
    }

    /// Headers plus a default `Content-Type`, for encodings a language's
    /// standard library doesn't add itself.
    pub(crate) fn headers_with_content_type(&self, value: &str) -> Vec<(String, String)> {
        let mut headers = self
            .headers
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect::<Vec<_>>();
        if !self.has_header("content-type") {
            headers.push(("Content-Type".to_owned(), value.to_owned()));
        }
        headers
    }

    /// Headers for generators that build the body themselves: a multipart
    /// body gets its boundary from the language library, and a urlencoded
    /// form needs the content type when the request doesn't name one.
    pub(crate) fn manual_headers(&self) -> Vec<(String, String)> {
        if self.body.is_multipart() {
            return self
                .headers
                .iter()
                .filter(|(name, _)| !name.eq_ignore_ascii_case("content-type"))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect();
        }
        if self.body.is_urlencoded() {
            return self.headers_with_content_type("application/x-www-form-urlencoded");
        }
        self.headers
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }
}

impl PreparedBody {
    pub(crate) fn is_multipart(&self) -> bool {
        matches!(
            self,
            Self::Form {
                multipart: true,
                ..
            }
        )
    }

    pub(crate) fn is_urlencoded(&self) -> bool {
        matches!(
            self,
            Self::Form {
                multipart: false,
                ..
            }
        )
    }
}

fn prepared_body(body: &ResolvedBody<'_>) -> Result<PreparedBody, String> {
    Ok(match body {
        ResolvedBody::None => PreparedBody::None,
        ResolvedBody::Json(text) | ResolvedBody::Xml(text) | ResolvedBody::Text(text)
            if text.trim().is_empty() =>
        {
            PreparedBody::None
        }
        ResolvedBody::Json(text) | ResolvedBody::Xml(text) | ResolvedBody::Text(text) => {
            PreparedBody::Raw(text.clone())
        }
        ResolvedBody::GraphQl {
            query, variables, ..
        } if query.trim().is_empty() && variables.trim().is_empty() => PreparedBody::None,
        ResolvedBody::GraphQl {
            query,
            variables,
            operation,
        } => PreparedBody::Raw(graphql_body(query, variables, operation)?),
        ResolvedBody::Form(fields) => {
            let fields = prepared_fields(fields);
            if fields.is_empty() {
                PreparedBody::None
            } else {
                PreparedBody::Form {
                    multipart: true,
                    fields,
                }
            }
        }
        ResolvedBody::FormUrlEncoded(fields) => {
            let fields = prepared_fields(fields);
            if fields.is_empty() {
                PreparedBody::None
            } else {
                PreparedBody::Form {
                    multipart: false,
                    fields,
                }
            }
        }
    })
}

fn prepared_fields(
    fields: &[rustman_core::domain::resolved::ResolvedField<'_>],
) -> Vec<PreparedField> {
    fields
        .iter()
        .filter(|field| !field.name.is_empty())
        .map(|field| PreparedField {
            name: field.name.clone(),
            value: match &field.value {
                FieldValue::Text(text) => PreparedValue::Text(text.clone()),
                FieldValue::File {
                    file_name,
                    mime_type,
                    ..
                } => PreparedValue::File {
                    path: file_name.unwrap_or("file").to_owned(),
                    mime_type: mime_type.as_ref().map(|mime| (*mime).to_owned()),
                },
            },
        })
        .collect()
}

fn resolved_query(request: &ResolvedRequest<'_>) -> Vec<(String, String)> {
    let mut query = request.query.clone();
    match &request.auth {
        Auth::ApiKey {
            name,
            value,
            location: ApiKeyLocation::Query,
        } if !name.is_empty() => query.push((name.clone(), value.clone())),
        Auth::OAuth2(oauth)
            if oauth.placement == TokenPlacement::Url && !oauth.token.access_token.is_empty() =>
        {
            let param = if oauth.token_param.is_empty() {
                "access_token"
            } else {
                oauth.token_param.as_str()
            };
            query.push((param.to_owned(), oauth.token.access_token.clone()));
        }
        _ => {}
    }
    query
}

fn auth_note(auth: &Auth<String>) -> Option<String> {
    let Auth::AwsV4(aws) = auth else {
        return None;
    };
    let region = if aws.region.is_empty() {
        "us-east-1"
    } else {
        aws.region.as_str()
    };
    let service = if aws.service.is_empty() {
        "execute-api"
    } else {
        aws.service.as_str()
    };
    Some(format!(
        "Sign this request with AWS Signature Version 4 (region {region}, service {service})."
    ))
}

/// `text` encoded as `application/x-www-form-urlencoded`, for generated
/// snippets whose language library wants the body as a string.
pub(crate) fn form_urlencoded(fields: &[PreparedField]) -> String {
    let mut pairs = Vec::new();
    for field in fields {
        let PreparedValue::Text(text) = &field.value else {
            continue;
        };
        pairs.push(format!(
            "{}={}",
            form_escape(&field.name),
            form_escape(text)
        ));
    }
    pairs.join("&")
}

fn form_escape(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(byte));
            }
            b' ' => out.push('+'),
            byte => {
                out.push('%');
                out.push(char::from(HEX[usize::from(byte >> 4)]));
                out.push(char::from(HEX[usize::from(byte & 0x0f)]));
            }
        }
    }
    out
}

/// A multipart field name safe to put inside a `Content-Disposition` header.
pub(crate) fn disposition_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\r' | '\n' => out.push(' '),
            ch => out.push(ch),
        }
    }
    out
}
