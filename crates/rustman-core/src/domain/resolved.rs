//! A request with its `{{variables}}` expanded: the one input every
//! transport and exporter works from.

use std::borrow::Cow;

use super::collection::SavedRequest;
use super::environment::AppEnvironment;
use super::headers::Headers;
use super::model::{Auth, Body, Request};
use super::request::{
    ApiKeyLocation, FormField, FormFieldType, HttpMethod, KeyValue, TokenPlacement, graphql_body,
};
use crate::template::resolve_url_in;
use crate::text::strip_json_comments;
use crate::url::{encode_query_component, split_fragment};
use crate::vars::{VariableScope, substitute_in};

/// What a request sends, variables expanded. File content is borrowed from
/// the request it was resolved from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRequest<'a> {
    pub method: HttpMethod,
    /// The URL with a scheme, without the query `query` carries.
    pub url: String,
    /// The enabled params, in order.
    pub query: Vec<(String, String)>,
    /// The enabled header rows in order, plus the `Content-Type` a JSON,
    /// GraphQL or text body implies when none is set.
    pub headers: Headers,
    pub auth: Auth<String>,
    pub body: ResolvedBody<'a>,
}

/// The body that is sent, variables expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedBody<'a> {
    None,
    Json(String),
    Xml(String),
    Text(String),
    /// The enabled fields of a multipart form.
    Form(Vec<ResolvedField<'a>>),
    /// The enabled fields of a URL-encoded form.
    FormUrlEncoded(Vec<ResolvedField<'a>>),
    GraphQl {
        query: String,
        variables: String,
        operation: String,
    },
}

/// An enabled form field, its name and text expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedField<'a> {
    pub name: String,
    pub value: FieldValue<'a>,
}

/// A form field's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldValue<'a> {
    Text(String),
    /// A file, carried inline as base64 (`None` until one is picked).
    File {
        file_name: Option<&'a str>,
        data: Option<&'a str>,
        mime_type: Option<&'a str>,
    },
}

impl Request {
    /// The request as sent with `env`'s variables.
    pub fn resolve(&self, env: Option<&AppEnvironment>) -> ResolvedRequest<'_> {
        self.resolve_in(&VariableScope::from_env(env))
    }

    /// The request as sent against every variable scope in `scope`.
    pub fn resolve_in(&self, scope: &VariableScope) -> ResolvedRequest<'_> {
        Sendable {
            method: &self.method,
            url: &self.url,
            params: &self.params,
            headers: &self.headers,
            auth: self.auth.effective(),
            body: self.body.effective(),
        }
        .resolve(scope)
    }
}

impl SavedRequest {
    /// The request as sent with `env`'s variables.
    pub fn resolve(&self, env: Option<&AppEnvironment>) -> ResolvedRequest<'_> {
        self.resolve_in(&VariableScope::from_env(env))
    }

    /// The request as sent against every variable scope in `scope`.
    pub fn resolve_in(&self, scope: &VariableScope) -> ResolvedRequest<'_> {
        Sendable {
            method: &self.method,
            url: &self.url,
            params: &self.params,
            headers: &self.headers,
            auth: self.effective_auth(),
            body: self.effective_body(),
        }
        .resolve(scope)
    }
}

/// What resolving needs from a request, borrowed from either model.
struct Sendable<'a> {
    method: &'a HttpMethod,
    url: &'a str,
    params: &'a [KeyValue],
    headers: &'a [KeyValue],
    auth: Auth<&'a str>,
    body: Body<'a>,
}

impl<'a> Sendable<'a> {
    fn resolve(self, scope: &VariableScope) -> ResolvedRequest<'a> {
        let sub = |text: &str| substitute_in(text, scope);
        let query: Vec<(String, String)> = self
            .params
            .iter()
            .filter(|p| p.enabled && !p.is_blank())
            .map(|p| (sub(&p.key), sub(&p.value)))
            .collect();
        let auth = self.auth.map(sub);
        let carries_query = !query.is_empty()
            || matches!(&auth, Auth::ApiKey { name, location: ApiKeyLocation::Query, .. } if !name.is_empty())
            || matches!(&auth, Auth::OAuth2(oauth) if oauth.placement == TokenPlacement::Url);
        let mut url = resolve_url_in(self.url, scope);
        // The query is sent from the params; a URL that still carries one
        // would send every value twice, which servers read as an array.
        if carries_query {
            let (before, fragment) = split_fragment(&url);
            if let Some(start) = before.find('?') {
                url = format!("{}{fragment}", &before[..start]);
            }
        }

        let mut headers: Headers = self
            .headers
            .iter()
            .filter(|h| h.enabled && !h.key.is_empty())
            .map(|h| (sub(&h.key), sub(&h.value)))
            .collect();
        let implied_type = match self.body {
            Body::Json(_) | Body::GraphQl { .. } => Some("application/json"),
            Body::Xml(_) => Some("application/xml"),
            Body::Text(_) => Some("text/plain"),
            Body::None | Body::Form(_) | Body::FormUrlEncoded(_) => None,
        };
        if let Some(content_type) = implied_type
            && !headers.contains("content-type")
        {
            headers.push("Content-Type", content_type);
        }

        ResolvedRequest {
            method: self.method.clone(),
            url,
            query,
            headers,
            auth,
            body: resolve_body(self.body, scope),
        }
    }
}

fn resolve_body<'a>(body: Body<'a>, scope: &VariableScope) -> ResolvedBody<'a> {
    let sub = |text: &str| substitute_in(text, scope);
    match body {
        Body::None => ResolvedBody::None,
        Body::Json(text) => {
            // Comments are editor-only: drop them before variables expand so a
            // commented-out `{{var}}` is not resolved, and again after so a
            // value that carries `//` cannot leak a comment onto the wire.
            let stripped = strip_json_comments(text);
            let expanded = sub(stripped.as_ref());
            let body = match strip_json_comments(&expanded) {
                Cow::Borrowed(_) => expanded,
                Cow::Owned(body) => body,
            };
            ResolvedBody::Json(body)
        }
        Body::Xml(text) => ResolvedBody::Xml(sub(text)),
        Body::Text(text) => ResolvedBody::Text(sub(text)),
        Body::GraphQl {
            query,
            variables,
            operation,
        } => ResolvedBody::GraphQl {
            query: sub(query),
            variables: sub(variables),
            operation: sub(operation),
        },
        Body::Form(fields) => ResolvedBody::Form(
            fields
                .iter()
                .filter(|f| f.enabled)
                .map(|f| resolve_field(f, scope))
                .collect(),
        ),
        Body::FormUrlEncoded(fields) => ResolvedBody::FormUrlEncoded(
            fields
                .iter()
                .filter(|f| f.enabled)
                .map(|f| ResolvedField {
                    name: sub(&f.key),
                    // URL-encoded forms are text only; a file field carried
                    // over from the multipart body contributes its text value.
                    value: FieldValue::Text(sub(&f.value)),
                })
                .collect(),
        ),
    }
}

fn resolve_field<'a>(field: &'a FormField, scope: &VariableScope) -> ResolvedField<'a> {
    ResolvedField {
        name: substitute_in(&field.key, scope),
        value: match field.field_type {
            FormFieldType::Text => FieldValue::Text(substitute_in(&field.value, scope)),
            FormFieldType::File => FieldValue::File {
                file_name: field.file_name.as_deref(),
                data: field.file_data.as_deref(),
                mime_type: field.mime_type.as_deref(),
            },
        },
    }
}

impl ResolvedBody<'_> {
    /// The body as the text that goes out, for scripts to read: a GraphQL
    /// request's JSON document, or its query when the variables can't be
    /// sent; nothing for no body or a form, which is no one text.
    pub fn sent_text(&self) -> String {
        match self {
            ResolvedBody::None | ResolvedBody::Form(_) | ResolvedBody::FormUrlEncoded(_) => {
                String::new()
            }
            ResolvedBody::Json(text) | ResolvedBody::Xml(text) | ResolvedBody::Text(text) => {
                text.clone()
            }
            ResolvedBody::GraphQl {
                query,
                variables,
                operation,
            } => graphql_body(query, variables, operation).unwrap_or_else(|_| query.clone()),
        }
    }
}

impl ResolvedRequest<'_> {
    /// The URL with the query, an API key or OAuth 2.0 token sent in the
    /// query, added the way the URL bar writes them: after any query the URL
    /// already has and before its `#fragment`.
    pub fn full_url(&self) -> String {
        let auth_query = match &self.auth {
            Auth::ApiKey {
                name,
                value,
                location: ApiKeyLocation::Query,
            } if !name.is_empty() => Some((name.as_str(), value.as_str())),
            Auth::OAuth2(oauth)
                if oauth.placement == TokenPlacement::Url
                    && !oauth.token.access_token.is_empty() =>
            {
                let param = if oauth.token_param.is_empty() {
                    "access_token"
                } else {
                    oauth.token_param.as_str()
                };
                Some((param, oauth.token.access_token.as_str()))
            }
            _ => None,
        };
        let (base, fragment) = split_fragment(&self.url);
        let mut url = base.to_owned();
        let mut has_query = base.contains('?');
        for (key, value) in self
            .query
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .chain(auth_query)
        {
            if !has_query {
                url.push('?');
                has_query = true;
            } else if !url.ends_with(['?', '&']) {
                url.push('&');
            }
            url.push_str(&encode_query_component(key));
            if !value.is_empty() {
                url.push('=');
                url.push_str(&encode_query_component(value));
            }
        }
        url.push_str(fragment);
        url
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::model::{AuthKind, BodyKind};
    use crate::domain::request::{AuthType, BodyType};

    fn env(vars: &[(&str, &str)]) -> AppEnvironment {
        AppEnvironment {
            id: "e".into(),
            name: "e".into(),
            variables: vars
                .iter()
                .map(|(k, v)| {
                    crate::domain::environment::EnvVariable::new((*k).to_owned(), (*v).to_owned())
                })
                .collect(),
            is_active: true,
            color: None,
            parent_id: None,
        }
    }

    fn row(key: &str, value: &str, enabled: bool) -> KeyValue {
        KeyValue {
            id: key.into(),
            key: key.into(),
            value: value.into(),
            enabled,
        }
    }

    fn request() -> Request {
        SavedRequest::new_in("c".into(), "r".into()).into()
    }

    #[test]
    fn variables_are_expanded_everywhere_that_is_sent() {
        let mut req = request();
        req.url = "{{host}}/items?page=1".into();
        req.params = vec![row("page", "{{page}}", true), row("off", "x", false)];
        req.headers = vec![row("X-Tenant", "{{tenant}}", true), row("", "x", true)];
        req.auth.active = AuthKind::Bearer;
        req.auth.bearer.token = "{{token}}".into();
        req.body.kind = BodyKind::Json;
        req.body.text = "{\"id\": \"{{id}}\"}".into();
        let vars = env(&[
            ("host", "api.example.com"),
            ("page", "2"),
            ("tenant", "acme"),
            ("token", "t0k"),
            ("id", "7"),
        ]);

        let resolved = req.resolve(Some(&vars));

        assert_eq!(resolved.url, "https://api.example.com/items");
        assert_eq!(resolved.query, [("page".to_owned(), "2".to_owned())]);
        assert_eq!(
            resolved.headers.iter().collect::<Vec<_>>(),
            [("X-Tenant", "acme"), ("Content-Type", "application/json")]
        );
        assert_eq!(
            resolved.auth,
            Auth::Bearer {
                token: "t0k".into()
            }
        );
        assert_eq!(resolved.body, ResolvedBody::Json("{\"id\": \"7\"}".into()));
        assert_eq!(resolved.full_url(), "https://api.example.com/items?page=2");
    }

    #[test]
    fn json_comments_are_dropped_before_the_body_is_sent() {
        let mut req = request();
        req.body.kind = BodyKind::Json;
        req.body.text =
            "{\n  // \"off\": true,\n  \"url\": \"https://x.io/a//b\",\n  \"on\": {{on}} // note\n}"
                .into();
        let resolved = req.resolve(Some(&env(&[("on", "true")])));
        assert_eq!(
            resolved.body,
            ResolvedBody::Json(
                "{\n  \n  \"url\": \"https://x.io/a//b\",\n  \"on\": true \n}".into()
            )
        );

        req.body.text = "{\"a\": {{raw}}\n}".into();
        let resolved = req.resolve(Some(&env(&[("raw", "1 // injected")])));
        assert_eq!(resolved.body, ResolvedBody::Json("{\"a\": 1 \n}".into()));
    }

    #[test]
    fn an_explicit_content_type_is_kept() {
        let mut req = request();
        req.body.kind = BodyKind::GraphQl;
        req.headers = vec![row("content-type", "application/graphql+json", true)];
        let resolved = req.resolve(None);
        assert_eq!(resolved.headers.len(), 1);
        assert_eq!(
            resolved.headers.get("Content-Type"),
            Some("application/graphql+json")
        );
    }

    #[test]
    fn a_text_body_is_sent_as_plain_text_unless_a_type_is_set() {
        let mut req = request();
        req.body.kind = BodyKind::Text;
        req.body.text = "hello".into();
        let resolved = req.resolve(None);
        assert_eq!(resolved.headers.get("Content-Type"), Some("text/plain"));
        assert_eq!(resolved.body, ResolvedBody::Text("hello".into()));

        req.headers = vec![row("content-type", "text/csv", true)];
        let resolved = req.resolve(None);
        assert_eq!(
            resolved.headers.iter().collect::<Vec<_>>(),
            [("content-type", "text/csv")]
        );
    }

    #[test]
    fn an_xml_body_is_sent_as_application_xml_unless_a_type_is_set() {
        let mut req = request();
        req.body.kind = BodyKind::Xml;
        req.body.text = "<note/>".into();
        let resolved = req.resolve(None);
        assert_eq!(
            resolved.headers.get("Content-Type"),
            Some("application/xml")
        );
        assert_eq!(resolved.body, ResolvedBody::Xml("<note/>".into()));

        req.headers = vec![row("content-type", "application/soap+xml", true)];
        let resolved = req.resolve(None);
        assert_eq!(
            resolved.headers.iter().collect::<Vec<_>>(),
            [("content-type", "application/soap+xml")]
        );
    }

    #[test]
    fn a_urlencoded_form_uses_every_enabled_row_as_text() {
        let mut req = request();
        req.body.kind = BodyKind::FormUrlEncoded;
        req.body.form = vec![
            FormField {
                id: "1".into(),
                key: "{{k}}".into(),
                value: "{{v}}".into(),
                field_type: FormFieldType::Text,
                enabled: true,
                file_name: None,
                file_data: None,
                mime_type: None,
            },
            FormField {
                id: "2".into(),
                key: "upload".into(),
                value: "fallback".into(),
                field_type: FormFieldType::File,
                enabled: true,
                file_name: Some("ignored.png".into()),
                file_data: Some("aGk=".into()),
                mime_type: Some("image/png".into()),
            },
            FormField {
                id: "3".into(),
                key: "off".into(),
                value: "no".into(),
                field_type: FormFieldType::Text,
                enabled: false,
                file_name: None,
                file_data: None,
                mime_type: None,
            },
        ];
        let resolved = req.resolve(Some(&env(&[("k", "name"), ("v", "rustman")])));
        assert_eq!(
            resolved.body,
            ResolvedBody::FormUrlEncoded(vec![
                ResolvedField {
                    name: "name".into(),
                    value: FieldValue::Text("rustman".into()),
                },
                ResolvedField {
                    name: "upload".into(),
                    value: FieldValue::Text("fallback".into()),
                },
            ])
        );
    }

    #[test]
    fn a_query_api_key_goes_into_the_url_and_replaces_its_written_query() {
        let mut req = request();
        req.url = "https://x.io/a?stale=1".into();
        req.auth.active = AuthKind::ApiKey;
        req.auth.api_key.name = "key".into();
        req.auth.api_key.value = "a b".into();
        req.auth.api_key.location = ApiKeyLocation::Query;
        let resolved = req.resolve(None);
        assert_eq!(resolved.url, "https://x.io/a");
        assert_eq!(resolved.full_url(), "https://x.io/a?key=a%20b");
    }

    #[test]
    fn an_oauth2_token_can_go_in_the_query() {
        let mut req = request();
        req.url = "https://x.io/a?stale=1#top".into();
        req.auth.active = AuthKind::OAuth2;
        req.auth.oauth2.token.access_token = "a b".into();
        req.auth.oauth2.placement = TokenPlacement::Url;
        let resolved = req.resolve(None);
        assert_eq!(resolved.url, "https://x.io/a#top");
        assert_eq!(resolved.full_url(), "https://x.io/a?access_token=a%20b#top");

        req.auth.oauth2.token_param = "token".into();
        let resolved = req.resolve(None);
        assert_eq!(resolved.full_url(), "https://x.io/a?token=a%20b#top");

        req.auth.oauth2.placement = TokenPlacement::Header;
        let resolved = req.resolve(None);
        assert_eq!(
            resolved.full_url(),
            "https://x.io/a?stale=1#top",
            "header placement leaves the URL alone"
        );

        req.auth.oauth2.placement = TokenPlacement::Url;
        req.auth.oauth2.token.access_token.clear();
        let resolved = req.resolve(None);
        assert_eq!(resolved.full_url(), "https://x.io/a#top");
    }

    #[test]
    fn the_query_goes_before_the_fragment() {
        let mut req = request();
        req.url = "https://x.io/a?stale=1#top".into();
        req.params = vec![row("q", "1", true), row("", "v", true), row("", "", true)];
        let resolved = req.resolve(None);
        assert_eq!(resolved.url, "https://x.io/a#top");
        assert_eq!(resolved.full_url(), "https://x.io/a?q=1&=v#top");
    }

    #[test]
    fn a_saved_request_resolves_like_its_model() {
        let mut saved = SavedRequest::new_in("c".into(), "r".into());
        saved.url = "{{host}}/a?x=1".into();
        saved.params = vec![row("q", "{{q}}", true)];
        saved.headers = vec![row("X-A", "{{q}}", true)];
        saved.api_key_name = "key".into();
        saved.api_key_value = "{{q}}".into();
        saved.api_key_location = ApiKeyLocation::Query;
        saved.body = "{\"a\": \"{{q}}\"}".into();
        let vars = env(&[("host", "x.io"), ("q", "v")]);
        for auth_type in [AuthType::None, AuthType::ApiKey, AuthType::Bearer] {
            for body_type in [BodyType::None, BodyType::Json, BodyType::GraphQL] {
                saved.auth_type = auth_type.clone();
                saved.body_type = body_type.clone();
                let model = Request::from(saved.clone());
                assert_eq!(
                    saved.resolve(Some(&vars)),
                    model.resolve(Some(&vars)),
                    "{auth_type:?} {body_type:?}"
                );
            }
        }
    }

    #[test]
    fn only_enabled_form_fields_are_sent() {
        let mut req = request();
        req.body.kind = BodyKind::Form;
        req.body.form = vec![
            FormField {
                id: "1".into(),
                key: "{{k}}".into(),
                value: "{{v}}".into(),
                field_type: FormFieldType::Text,
                enabled: true,
                file_name: None,
                file_data: None,
                mime_type: None,
            },
            FormField {
                id: "2".into(),
                key: "off".into(),
                value: String::new(),
                field_type: FormFieldType::Text,
                enabled: false,
                file_name: None,
                file_data: None,
                mime_type: None,
            },
        ];
        let resolved = req.resolve(Some(&env(&[("k", "name"), ("v", "rustman")])));
        assert_eq!(
            resolved.body,
            ResolvedBody::Form(vec![ResolvedField {
                name: "name".into(),
                value: FieldValue::Text("rustman".into()),
            }])
        );
    }
}
