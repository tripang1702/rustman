use crate::state::response_view::{ResponseView, Sent};
use iced::widget::text_editor;
use iced_code_editor::CodeEditor;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::consts::{BODY_PASTE_LIMIT, VIEWER_PAGE_BYTES, VIEWER_PAGE_LINES};
use crate::domain::{
    collection::SavedRequest,
    request::{
        ApiKeyLocation, AuthType, BodyType, FormField, HttpMethod, KeyValue, OAuth2Grant,
        TokenPlacement,
    },
    response::HttpResponse,
};
use crate::jobs::{JobKind, JobManager};

#[derive(Debug, Default)]
pub struct WsState {
    pub url: String,
    pub connected: bool,
    pub connecting: bool,
    pub draft: String,
    pub messages: WsFeed,
    pub outgoing_tx: Option<mpsc::Sender<String>>,
}

pub type SseReceiver = mpsc::Receiver<Result<crate::services::http::SseEvent, String>>;
pub type SseReceiverSlot = std::sync::Arc<std::sync::Mutex<Option<SseReceiver>>>;

fn new_sse_slot() -> SseReceiverSlot {
    std::sync::Arc::new(std::sync::Mutex::new(None))
}

/// State for an SSE response streaming into the tab's Response Body. The
/// send task parks the event receiver in `receiver` when the headers arrive;
/// the subscription takes it over. Transient: never part of the session.
#[derive(Debug)]
pub struct SseState {
    pub active: bool,
    /// The `JobKind::Request` generation the open stream belongs to, so late
    /// messages from a replaced or cancelled stream are ignored.
    pub generation: u64,
    receiver: SseReceiverSlot,
}

impl Default for SseState {
    fn default() -> Self {
        Self {
            active: false,
            generation: 0,
            receiver: new_sse_slot(),
        }
    }
}

impl SseState {
    /// A new send starts: stop any previous stream and give this generation
    /// an empty receiver slot. The send task fills it if the response is an
    /// event stream.
    pub fn begin(&mut self, generation: u64) {
        self.active = false;
        self.generation = generation;
        self.receiver = new_sse_slot();
    }

    pub fn receiver_slot(&self) -> SseReceiverSlot {
        self.receiver.clone()
    }

    /// Stop the stream, dropping a receiver the subscription hasn't taken
    /// yet (the subscription itself unsubscribes once `active` is false).
    pub fn stop(&mut self) {
        self.active = false;
        if let Ok(mut slot) = self.receiver.lock() {
            *slot = None;
        }
    }
}

/// Messages a WebSocket feed keeps, the oldest dropped first. Each keeps at
/// most [`PREVIEW_BYTES`] of its text, so a busy socket stays under a few
/// megabytes.
pub const FEED_MESSAGES: usize = 1_000;
/// Text a feed message keeps; past it the message is cut with "…".
const PREVIEW_BYTES: usize = 4 * 1024;
/// Leading bytes of a binary frame shown in hex.
const HEX_PREVIEW_BYTES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsFrame {
    Sent,
    Received,
    Binary,
}

#[derive(Debug, Clone)]
pub struct WsMessage {
    pub text: String,
    pub frame: WsFrame,
}

impl WsMessage {
    /// A text frame, cut to the preview length.
    pub fn text(text: &str, frame: WsFrame) -> Self {
        let head = rustman_core::text::head_capped(text, PREVIEW_BYTES);
        let text = if head.len() < text.len() { format!("{head}…") } else { head.to_owned() };
        WsMessage { text, frame }
    }

    /// A binary frame: its size and its first bytes in hex.
    #[cfg(test)]
    pub fn binary(data: &[u8]) -> Self {
        Self::binary_preview(data.len(), &data[..data.len().min(HEX_PREVIEW_BYTES)])
    }

    /// A binary frame from its length and the leading bytes kept for the
    /// preview, so the whole frame never crosses the channel.
    pub fn binary_preview(len: usize, head: &[u8]) -> Self {
        use std::fmt::Write as _;
        let mut text = format!("binary · {}", rustman_core::text::human_size(len));
        for (i, byte) in head.iter().take(HEX_PREVIEW_BYTES).enumerate() {
            let _ = write!(text, "{}{byte:02x}", if i == 0 { " · " } else { " " });
        }
        if len > head.len() {
            text.push_str(" …");
        }
        WsMessage { text, frame: WsFrame::Binary }
    }
}

/// A socket's messages, newest last, at most [`FEED_MESSAGES`] of them.
#[derive(Debug, Default)]
pub struct WsFeed {
    messages: std::collections::VecDeque<WsMessage>,
    /// Messages ever pushed, so each one has a number that stays its own.
    pushed: u64,
}

impl WsFeed {
    pub fn push(&mut self, message: WsMessage) {
        if self.messages.len() == FEED_MESSAGES {
            self.messages.pop_front();
        }
        self.messages.push_back(message);
        self.pushed += 1;
    }

    pub fn clear(&mut self) {
        self.messages.clear();
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// The newest `n` messages, oldest first, each with its sequence number.
    pub fn newest(&self, n: usize) -> impl Iterator<Item = (u64, &WsMessage)> {
        let skip = self.messages.len().saturating_sub(n);
        let first = self.pushed - self.messages.len() as u64 + skip as u64;
        (first..).zip(self.messages.iter().skip(skip))
    }
}

/// A rich preview for a binary response body, populated asynchronously once
/// the response arrives (see `AppMsg::SpreadsheetPreviewReady` and
/// `AppMsg::ImagePreviewReady`). `None` means either the response isn't
/// binary, the binary type has no richer preview, or the preview hasn't
/// finished parsing yet.
#[derive(Default)]
pub enum ResponsePreview {
    #[default]
    None,
    Spreadsheet(Result<crate::services::spreadsheet::ParsedSheet, String>),
    Image(Result<crate::services::image::DecodedImage, String>),
}

/// One `test(name, condition)` call's outcome from a test script run.
#[derive(Debug, Clone)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
}

/// The field an open variable-completion popup inserts into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionField {
    Url,
    HeaderKey(String),
    HeaderValue(String),
    ParamKey(String),
    ParamValue(String),
    RequestVarKey(String),
    RequestVarValue(String),
}

/// The open variable-completion popup: which field it belongs to, what has
/// been typed after the opening `{{`, and where the caret was in that field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub field: CompletionField,
    pub query: String,
    /// The highlighted suggestion, indexing into the matching entries.
    pub selected: usize,
    /// Caret byte offset in the field text when the popup was opened or
    /// last tracked. The query only scans before it and accepting replaces
    /// the open placeholder up to it, preserving any text after the caret.
    pub cursor: usize,
}

pub struct RequestTabState {
    pub id: String,
    pub title: String,
    pub method: HttpMethod,
    pub url: String,
    /// Live content of the URL bar. The bar is a multi-line editor
    /// constrained to one line (see `RequestMsg::UrlEdited`): unlike the old
    /// single-line input it never shapes megabytes on paste, because huge
    /// pastes are routed to import before they can land. `url` stays the
    /// canonical value — every writer goes through `set_url` so the two can
    /// never disagree.
    pub url_editor: text_editor::Content,
    pub headers: Vec<KeyValue>,
    pub params: Vec<KeyValue>,
    pub body_type: BodyType,
    pub body_editor: CodeEditor,
    /// The JSON syntax error in `body_editor`, refreshed whenever the body
    /// text or type changes while `body_type` is `Json`. `None` for valid
    /// JSON, an empty body, or any other body type.
    pub body_json_error: Option<String>,
    /// GraphQL variables pane. Holds JSON text; only sent when `body_type` is
    /// `GraphQL` (the query lives in `body_editor`).
    pub graphql_variables_editor: CodeEditor,
    /// GraphQL operation to run when the query defines more than one.
    pub graphql_operation: String,
    /// Transient GraphQL schema explorer, query builder and completion state.
    pub graphql: crate::state::graphql::GraphQlState,
    pub form_fields: Vec<FormField>,
    /// Expanded editors for big form values, by field id. A value too big for
    /// an inline cell gets a preview row; expanding opens one bounded page in
    /// the same code-editor UI as the response viewer, fully editable with
    /// write-back into the field value. Not persisted: entries die with the
    /// tab, and stale ids are harmless (looked up per render).
    pub form_viewers: std::collections::HashMap<String, FormValueEditor>,
    pub auth_type: AuthType,
    pub bearer_token: String,
    pub basic_user: String,
    pub basic_pass: String,
    pub api_key_name: String,
    pub api_key_value: String,
    pub api_key_location: ApiKeyLocation,
    pub cookie_string: String,
    pub cookies: Vec<KeyValue>,
    pub jwt_secret: String,
    pub jwt_subject: String,
    pub jwt_algo: String,
    pub wsse_username: String,
    pub wsse_password: String,
    pub digest_username: String,
    pub digest_password: String,
    pub ntlm_username: String,
    pub ntlm_password: String,
    pub ntlm_domain: String,
    pub oauth2_grant: OAuth2Grant,
    pub oauth2_authorization_url: String,
    pub oauth2_access_token_url: String,
    pub oauth2_refresh_token_url: String,
    pub oauth2_client_id: String,
    pub oauth2_client_secret: String,
    pub oauth2_scope: String,
    pub oauth2_username: String,
    pub oauth2_password: String,
    pub oauth2_redirect_uri: String,
    pub oauth2_token_id: String,
    pub oauth2_token_placement: TokenPlacement,
    pub oauth2_token_prefix: String,
    pub oauth2_token_param: String,
    pub oauth2_auto_fetch: bool,
    pub oauth2_auto_refresh: bool,
    pub oauth2_access_token: String,
    pub oauth2_refresh_token: String,
    pub oauth2_expires_at: i64,
    pub oauth2_extra_params: Vec<KeyValue>,
    pub aws_access_key_id: String,
    pub aws_secret_access_key: String,
    pub aws_session_token: String,
    pub aws_region: String,
    pub aws_service: String,
    pub aws_profile_name: String,
    pub pre_request_editor: CodeEditor,
    pub post_response_editor: CodeEditor,
    pub test_editor: CodeEditor,
    pub active_request_tab: crate::message::RequestTab,
    pub active_response_tab: crate::message::ResponseTab,
    pub response: Option<HttpResponse>,
    /// Display strings for `response`, derived when it is set.
    pub response_view: Option<ResponseView>,
    /// The request last put on the wire, for the loading state and the
    /// failure card.
    pub sent: Option<Sent>,
    /// Whether the failure card shows the raw error.
    pub failure_details_open: bool,
    /// What the tab strip shows, refreshed after every update.
    pub strip_label: StripLabel,
    /// The user has worked with this tab (opened it, focused or pasted into
    /// its URL). Until then a lone pristine tab shows the Start card.
    pub revealed: bool,
    pub is_loading: bool,
    pub modified: bool,
    pub body_indent_tabs: bool,
    pub response_editor: CodeEditor,
    pub response_viewer_lines: usize,
    /// `Some(full_len)` when the body shown in `response_editor` is only part
    /// of the real response body (see `set_viewer_content`), so the UI can
    /// say so instead of silently showing partial data.
    pub response_truncated_bytes: Option<usize>,
    /// The full display text (pretty JSON when applicable, else raw), paged
    /// into `response_editor` a page at a time — see `VIEWER_PAGE_BYTES`.
    /// Kept whole so any page is viewable; the editor only ever holds one.
    pub viewer_full: String,
    /// Byte offsets where each viewer page starts (first is always 0).
    /// More than one entry means the body is paged.
    pub viewer_page_starts: Vec<usize>,
    /// Rendered blocks of an HTML body (`None` for non-HTML).
    /// Set alongside the viewer content; cleared on every new response.
    pub html_preview: Option<crate::services::format::HtmlDocument>,
    /// Whether an HTML response body is shown as its rendered preview or raw
    /// source. Transient viewer UI; reset when a new response arrives.
    pub html_view: crate::message::HtmlViewMode,
    /// Currently shown page into `viewer_page_starts`.
    pub viewer_page: usize,
    /// Find bar over the whole of `viewer_full` (not just the shown page).
    /// Rescanned in `set_viewer_content`; driven by `ResponseMsg::Search*`.
    pub viewer_search: crate::services::format::BodySearch,
    pub viewer_full_is_json: bool,
    pub viewer_processing: bool,
    pub response_preview: ResponsePreview,
    /// Results of the last test-script run against this tab's response.
    pub test_results: Vec<TestResult>,
    /// Set if the pre-request or test script itself failed to run (syntax
    /// error, unknown function, etc.) — distinct from a test *assertion*
    /// failing, which shows up as a normal failed `TestResult` instead.
    pub script_error: Option<String>,
    /// `print(...)` calls from the last pre-request + test script run,
    /// in order, for debugging a script without needing an assertion.
    pub script_logs: Vec<rustman_core::script::ScriptLog>,
    /// `script_logs` as one selectable text_editor's content, capped (see
    /// `console::shown_text`) and kept in sync wherever `script_logs` is
    /// set. A plain `text` widget can't be selected or copied in this iced
    /// version, and there's no read-only mode, so only non-edit actions are
    /// performed on it.
    pub console_editor: text_editor::Content,
    pub ws: WsState,
    pub sse: SseState,
    pub saved_as: Option<(String, String)>,
    pub jobs: JobManager,
    pub undo: Vec<EditSnapshot>,
    pub redo: Vec<EditSnapshot>,
    pub last_edit: Option<EditKind>,
    pub headers_bulk: Option<text_editor::Content>,
    pub params_bulk: Option<text_editor::Content>,
    pub show_basic_pass: bool,
    /// Per-request settings; `None` uses the app default (Settings → General).
    pub timeout_ms: Option<u64>,
    pub timeout_text: String,
    pub follow_redirects: Option<bool>,
    pub max_redirects: Option<usize>,
    pub max_redirects_text: String,
    pub encode_url: Option<bool>,
    /// Per-request TLS certificate policy; `None` inherits the collection's
    /// setting (and then the app default).
    pub accept_invalid_certs: Option<bool>,
    /// Variables saved with this request (request scope). Edited from the
    /// saved request; carried so a send resolves them.
    pub request_vars: Vec<rustman_core::domain::environment::EnvVariable>,
    /// Runner tags as typed, comma-separated; parsed when the request is
    /// built for saving or sending.
    pub tags_text: String,
    /// The folder the saved request sits in, for folder-scope variables.
    pub saved_group_id: Option<String>,
    /// The collection whose scope this tab resolves against even when the
    /// tab is not linked to a saved request (an example's Try tab). Not
    /// persisted: a saved link carries the collection itself.
    pub scope_collection_id: Option<String>,
    /// Variable autocomplete popup, transient (not persisted).
    pub completion: Option<Completion>,
    /// The field last edited, so Alt+Space can reopen completion there.
    pub last_edit_field: Option<CompletionField>,
}

/// Identifies the field an edit targets, so a run of keystrokes in one field
/// coalesces into a single undo entry instead of one per character.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditKind {
    Url,
    /// A row's field, by the row's id.
    HeaderKey(String),
    HeaderValue(String),
    ParamKey(String),
    ParamValue(String),
    HeadersBulk,
    ParamsBulk,
    Bearer,
    BasicUser,
    BasicPass,
    ApiKeyName,
    ApiKeyValue,
    Cookie,
    JwtSecret,
    JwtSubject,
    WsseUsername,
    WssePassword,
    DigestUsername,
    DigestPassword,
    NtlmUsername,
    NtlmPassword,
    NtlmDomain,
    OAuth2(crate::message::OAuth2Field),
    AwsV4(crate::message::AwsV4Field),
    OAuth2ExtraKey(String),
    OAuth2ExtraValue(String),
    /// A form row's field, by the row's id.
    FormKey(String),
    FormValue(String),
    /// The body or GraphQL variables editor, which keep their own history.
    Body,
    GraphQlOperation,
    Timeout,
    MaxRedirects,
    Tags,
    /// A request-scoped variable row's field, by the row's id.
    VarKey(String),
    VarValue(String),
    VarDescription(String),
}

/// What a checkpoint keeps besides the request line, params, headers, auth
/// and body type. Form rows and body text can each run to megabytes, so only
/// the checkpoints of edits that change them copy them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keeps {
    Fields,
    Form,
    /// The form rows and the body and GraphQL variables text too.
    Body,
}

/// A restorable checkpoint of the request fields. Form rows and body text
/// are kept only by the checkpoints of edits that change them (see
/// [`Keeps`]); body and script typing otherwise goes through the editors'
/// own undo history.
#[derive(Clone, PartialEq)]
pub struct EditSnapshot {
    url: String,
    method: HttpMethod,
    params: Vec<KeyValue>,
    headers: Vec<KeyValue>,
    auth_type: AuthType,
    bearer_token: String,
    basic_user: String,
    basic_pass: String,
    api_key_name: String,
    api_key_value: String,
    api_key_location: ApiKeyLocation,
    cookie_string: String,
    jwt_secret: String,
    jwt_subject: String,
    jwt_algo: String,
    wsse_username: String,
    wsse_password: String,
    digest_username: String,
    digest_password: String,
    ntlm_username: String,
    ntlm_password: String,
    ntlm_domain: String,
    oauth2_grant: OAuth2Grant,
    oauth2_authorization_url: String,
    oauth2_access_token_url: String,
    oauth2_refresh_token_url: String,
    oauth2_client_id: String,
    oauth2_client_secret: String,
    oauth2_scope: String,
    oauth2_username: String,
    oauth2_password: String,
    oauth2_redirect_uri: String,
    oauth2_token_id: String,
    oauth2_token_placement: TokenPlacement,
    oauth2_token_prefix: String,
    oauth2_token_param: String,
    oauth2_auto_fetch: bool,
    oauth2_auto_refresh: bool,
    oauth2_access_token: String,
    oauth2_refresh_token: String,
    oauth2_expires_at: i64,
    oauth2_extra_params: Vec<KeyValue>,
    aws_access_key_id: String,
    aws_secret_access_key: String,
    aws_session_token: String,
    aws_region: String,
    aws_service: String,
    aws_profile_name: String,
    body_type: BodyType,
    graphql_operation: String,
    form_fields: Option<Vec<FormField>>,
    body: Option<Box<BodySnapshot>>,
    timeout_ms: Option<u64>,
    timeout_text: String,
    follow_redirects: Option<bool>,
    max_redirects: Option<usize>,
    max_redirects_text: String,
    encode_url: Option<bool>,
    accept_invalid_certs: Option<bool>,
    request_vars: Vec<rustman_core::domain::environment::EnvVariable>,
    tags_text: String,
}

impl EditSnapshot {
    /// Whether restoring it brings body text back.
    pub fn keeps_body(&self) -> bool {
        self.body.is_some()
    }

    fn keeps(&self) -> Keeps {
        match (&self.body, &self.form_fields) {
            (Some(_), _) => Keeps::Body,
            (None, Some(_)) => Keeps::Form,
            (None, None) => Keeps::Fields,
        }
    }

    /// About how much text it holds.
    fn bytes(&self) -> usize {
        let rows = |rows: &[KeyValue]| rows.iter().map(|r| r.key.len() + r.value.len()).sum::<usize>();
        let fields = [
            &self.url,
            &self.bearer_token,
            &self.basic_user,
            &self.basic_pass,
            &self.api_key_name,
            &self.api_key_value,
            &self.cookie_string,
            &self.jwt_secret,
            &self.jwt_subject,
            &self.jwt_algo,
            &self.wsse_username,
            &self.wsse_password,
            &self.digest_username,
            &self.digest_password,
            &self.ntlm_username,
            &self.ntlm_password,
            &self.ntlm_domain,
            &self.oauth2_authorization_url,
            &self.oauth2_access_token_url,
            &self.oauth2_refresh_token_url,
            &self.oauth2_client_id,
            &self.oauth2_client_secret,
            &self.oauth2_scope,
            &self.oauth2_username,
            &self.oauth2_password,
            &self.oauth2_redirect_uri,
            &self.oauth2_token_id,
            &self.oauth2_token_prefix,
            &self.oauth2_token_param,
            &self.graphql_operation,
            &self.oauth2_access_token,
            &self.oauth2_refresh_token,
            &self.aws_access_key_id,
            &self.aws_secret_access_key,
            &self.aws_session_token,
            &self.aws_region,
            &self.aws_service,
            &self.aws_profile_name,
            &self.tags_text,
        ];
        let form = self.form_fields.as_ref().map_or(0, |form| {
            form.iter()
                .map(|f| f.key.len() + f.value.len() + f.file_data.as_ref().map_or(0, String::len))
                .sum()
        });
        let body = self.body.as_ref().map_or(0, |b| b.text.len() + b.graphql_variables.len());
        let vars = self
            .request_vars
            .iter()
            .map(|v| v.key.len() + v.value.len() + v.description.len())
            .sum::<usize>();
        fields.iter().map(|f| f.len()).sum::<usize>()
            + rows(&self.params)
            + rows(&self.headers)
            + rows(&self.oauth2_extra_params)
            + form
            + body
            + vars
    }
}

/// Undo checkpoints a tab keeps, and the bytes they may hold together: one
/// taken before an import carries the whole body, files included.
const UNDO_ENTRIES: usize = 200;
const UNDO_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, PartialEq)]
struct BodySnapshot {
    text: String,
    graphql_variables: String,
}

/// The tab strip's label for one tab: the title fitted to the tab, and the
/// tab's width. `key` identifies the inputs it was derived from, so it is
/// only recomputed when the title, URL or method change.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StripLabel {
    pub key: u64,
    pub text: String,
    pub width: f32,
    pub cut: bool,
}

impl RequestTabState {
    /// The tab as a request: the one conversion from editor state to the
    /// model. Identity is the tab's own; saving sets the collection.
    pub fn to_request(&self) -> rustman_core::domain::model::Request {
        use rustman_core::domain::model::{
            ApiKeyAuth, AuthSettings, AwsV4Settings, BasicAuth, BearerAuth, BodySettings,
            CookieAuth, DigestAuth, JwtAuth, NtlmAuth, OAuth2Settings, OAuth2Token, Request,
            Scripts, WsseAuth,
        };
        Request {
            id: self.id.clone().into(),
            collection_id: self
                .saved_as
                .as_ref()
                .map(|(c, _)| c.clone())
                .or_else(|| self.scope_collection_id.clone())
                .unwrap_or_default()
                .into(),
            group_id: self.saved_group_id.clone().map(Into::into),
            sort_order: 0,
            name: self.title.clone(),
            method: self.method.clone(),
            url: self.url.clone(),
            params: self.params.clone(),
            headers: self.headers.clone(),
            body: BodySettings {
                kind: self.body_type.clone().into(),
                text: self.body_editor.content(),
                graphql_variables: self.graphql_variables_editor.content(),
                graphql_operation: self.graphql_operation.clone(),
                form: self.form_fields.clone(),
            },
            auth: AuthSettings {
                active: self.auth_type.clone().into(),
                basic: BasicAuth {
                    user: self.basic_user.clone(),
                    pass: self.basic_pass.clone(),
                },
                bearer: BearerAuth {
                    token: self.bearer_token.clone(),
                },
                api_key: ApiKeyAuth {
                    name: self.api_key_name.clone(),
                    value: self.api_key_value.clone(),
                    location: self.api_key_location,
                },
                cookie: CookieAuth {
                    cookies: self.cookie_string.clone(),
                },
                jwt: JwtAuth {
                    secret: self.jwt_secret.clone(),
                    subject: self.jwt_subject.clone(),
                },
                wsse: WsseAuth {
                    username: self.wsse_username.clone(),
                    password: self.wsse_password.clone(),
                },
                digest: DigestAuth {
                    username: self.digest_username.clone(),
                    password: self.digest_password.clone(),
                },
                ntlm: NtlmAuth {
                    username: self.ntlm_username.clone(),
                    password: self.ntlm_password.clone(),
                    domain: self.ntlm_domain.clone(),
                },
                oauth2: OAuth2Settings {
                    grant: self.oauth2_grant,
                    authorization_url: self.oauth2_authorization_url.clone(),
                    access_token_url: self.oauth2_access_token_url.clone(),
                    refresh_token_url: self.oauth2_refresh_token_url.clone(),
                    client_id: self.oauth2_client_id.clone(),
                    client_secret: self.oauth2_client_secret.clone(),
                    scope: self.oauth2_scope.clone(),
                    username: self.oauth2_username.clone(),
                    password: self.oauth2_password.clone(),
                    redirect_uri: self.oauth2_redirect_uri.clone(),
                    token_id: self.oauth2_token_id.clone(),
                    placement: self.oauth2_token_placement,
                    token_prefix: self.oauth2_token_prefix.clone(),
                    token_param: self.oauth2_token_param.clone(),
                    auto_fetch: self.oauth2_auto_fetch,
                    auto_refresh: self.oauth2_auto_refresh,
                    token: OAuth2Token {
                        access_token: self.oauth2_access_token.clone(),
                        refresh_token: self.oauth2_refresh_token.clone(),
                        expires_at: self.oauth2_expires_at,
                    },
                    extra_params: self.oauth2_extra_params.clone(),
                },
                aws_v4: AwsV4Settings {
                    access_key_id: self.aws_access_key_id.clone(),
                    secret_access_key: self.aws_secret_access_key.clone(),
                    session_token: self.aws_session_token.clone(),
                    region: self.aws_region.clone(),
                    service: self.aws_service.clone(),
                    profile_name: self.aws_profile_name.clone(),
                },
            },
            script_cookies: self.cookies.clone(),
            scripts: Scripts {
                pre_request: self.pre_request_editor.content(),
                post_response: self.post_response_editor.content(),
                test: self.test_editor.content(),
            },
            timeout_ms: self.timeout_ms,
            follow_redirects: self.follow_redirects,
            max_redirects: self.max_redirects,
            encode_url: self.encode_url,
            accept_invalid_certs: self.accept_invalid_certs,
            request_vars: self
                .request_vars
                .iter()
                .filter(|v| !v.key.trim().is_empty())
                .cloned()
                .collect(),
            tags: rustman_core::runner::parse_tag_list(&self.tags_text),
        }
    }

    /// Whether the tab holds `saved` as it was saved or, given `None`, a
    /// blank request. The name doesn't count, and params count by content:
    /// opening a request rebuilds them from its URL under fresh ids.
    pub fn matches_saved(&self, saved: Option<&SavedRequest>) -> bool {
        fn rows(rows: &[KeyValue]) -> Vec<(&str, &str, bool)> {
            rows.iter().map(|r| (r.key.as_str(), r.value.as_str(), r.enabled)).collect()
        }
        let saved = saved.cloned().unwrap_or_else(|| SavedRequest::new_in(String::new(), String::new()));
        let (opened_url, opened_params) = crate::domain::request::reconcile_url_params(&saved.url, &saved.params);
        let query = (self.url.as_str(), rows(&self.params));
        if query != (saved.url.as_str(), rows(&saved.params)) && query != (opened_url.as_str(), rows(&opened_params)) {
            return false;
        }
        if self.jwt_algo != saved.jwt_algo {
            return false;
        }
        let saved = rustman_core::domain::model::Request::from(saved);
        let mut mine = self.to_request();
        mine.id.clone_from(&saved.id);
        mine.collection_id.clone_from(&saved.collection_id);
        mine.group_id.clone_from(&saved.group_id);
        mine.sort_order = saved.sort_order;
        mine.name.clone_from(&saved.name);
        mine.url.clone_from(&saved.url);
        mine.params.clone_from(&saved.params);
        mine == saved
    }

    /// Never saved, no URL, no edits, no response.
    pub fn is_pristine(&self) -> bool {
        self.saved_as.is_none() && self.url.trim().is_empty() && !self.modified && self.response.is_none()
    }

    /// Show `resp` and derive what the header and failure card say.
    pub fn set_response(&mut self, resp: HttpResponse, timeout_ms: u64) {
        let elapsed = self.sent.as_ref().map_or_else(Default::default, |s| s.started.elapsed());
        self.response_view = Some(ResponseView::of(&resp, self.sent.as_ref(), elapsed, timeout_ms));
        self.failure_details_open = false;
        self.response = Some(resp);
    }

    pub fn new() -> Self {
        Self::from_parts(EditorText::EMPTY)
    }

    /// The collection this tab's request belongs or resolves against, if any.
    pub fn collection_id(&self) -> Option<&str> {
        self.saved_as
            .as_ref()
            .map(|(collection, _)| collection.as_str())
            .or(self.scope_collection_id.as_deref())
    }

    /// A fresh tab whose editors open on `text`. Every editor is built here
    /// and only here: each one costs font measurement, so building one only
    /// to replace it doubles the cost of opening a tab.
    fn from_parts(text: EditorText<'_>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            title: "New Request".to_owned(),
            method: HttpMethod::Get,
            url_editor: text_editor::Content::with_text(&text.url),
            url: text.url,
            headers: Vec::new(),
            params: Vec::new(),
            body_type: BodyType::None,
            body_editor: make_code_editor(text.body, text.body_syntax),
            body_json_error: None,
            graphql_variables_editor: make_code_editor(text.graphql_variables, "json"),
            graphql_operation: text.graphql_operation.to_owned(),
            graphql: crate::state::graphql::GraphQlState::default(),
            form_fields: Vec::new(),
            form_viewers: std::collections::HashMap::new(),
            auth_type: AuthType::None,
            bearer_token: String::new(),
            basic_user: String::new(),
            basic_pass: String::new(),
            api_key_name: String::new(),
            api_key_value: String::new(),
            api_key_location: ApiKeyLocation::Header,
            cookie_string: String::new(),
            cookies: Vec::new(),
            jwt_secret: String::new(),
            jwt_subject: String::new(),
            jwt_algo: "HS256".to_owned(),
            wsse_username: String::new(),
            wsse_password: String::new(),
            digest_username: String::new(),
            digest_password: String::new(),
            ntlm_username: String::new(),
            ntlm_password: String::new(),
            ntlm_domain: String::new(),
            oauth2_grant: OAuth2Grant::ClientCredentials,
            oauth2_authorization_url: String::new(),
            oauth2_access_token_url: String::new(),
            oauth2_refresh_token_url: String::new(),
            oauth2_client_id: String::new(),
            oauth2_client_secret: String::new(),
            oauth2_scope: String::new(),
            oauth2_username: String::new(),
            oauth2_password: String::new(),
            oauth2_redirect_uri: String::new(),
            oauth2_token_id: String::new(),
            oauth2_token_placement: TokenPlacement::Header,
            oauth2_token_prefix: String::new(),
            oauth2_token_param: String::new(),
            oauth2_auto_fetch: false,
            oauth2_auto_refresh: false,
            oauth2_access_token: String::new(),
            oauth2_refresh_token: String::new(),
            oauth2_expires_at: 0,
            oauth2_extra_params: Vec::new(),
            aws_access_key_id: String::new(),
            aws_secret_access_key: String::new(),
            aws_session_token: String::new(),
            aws_region: String::new(),
            aws_service: String::new(),
            aws_profile_name: String::new(),
            pre_request_editor: make_code_editor(text.pre_request_script, "txt"),
            post_response_editor: make_code_editor(text.post_response_script, "txt"),
            test_editor: make_code_editor(text.test_script, "txt"),
            active_request_tab: crate::message::RequestTab::Params,
            active_response_tab: crate::message::ResponseTab::Body,
            ws: WsState::default(),
            sse: SseState::default(),
            response: None,
            response_view: None,
            sent: None,
            failure_details_open: false,
            strip_label: StripLabel::default(),
            revealed: false,
            is_loading: false,
            modified: false,
            body_indent_tabs: false,
            response_editor: make_code_editor("", "txt"),
            response_viewer_lines: 0,
            response_truncated_bytes: None,
            viewer_full: String::new(),
            viewer_page_starts: Vec::new(),
            html_preview: None,
            html_view: crate::message::HtmlViewMode::default(),
            viewer_page: 0,
            viewer_search: crate::services::format::BodySearch::default(),
            viewer_full_is_json: false,
            viewer_processing: false,
            response_preview: ResponsePreview::default(),
            test_results: Vec::new(),
            script_error: None,
            script_logs: Vec::new(),
            console_editor: text_editor::Content::new(),
            saved_as: None,
            jobs: JobManager::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: None,
            headers_bulk: None,
            params_bulk: None,
            show_basic_pass: false,
            timeout_ms: None,
            timeout_text: String::new(),
            follow_redirects: None,
            max_redirects: None,
            max_redirects_text: String::new(),
            encode_url: None,
            accept_invalid_certs: None,
            request_vars: Vec::new(),
            tags_text: String::new(),
            saved_group_id: None,
            scope_collection_id: None,
            completion: None,
            last_edit_field: None,
        }
    }

    /// Set the URL and rebuild the bar content to match. Use for every
    /// programmatic replacement (import, param sync, restore) — cursor reset
    /// is correct there. Per-keystroke typing must NOT go through here: it
    /// performs into the existing editor so the cursor survives.
    pub fn set_url(&mut self, url: String) {
        self.url = url;
        self.url_editor = text_editor::Content::with_text(&self.url);
    }

    /// Set the URL and leave the bar caret at `cursor` (a byte offset into
    /// the URL), e.g. after accepting a variable in the middle of the bar.
    pub fn set_url_with_cursor(&mut self, url: String, cursor: usize) {
        let mut column = cursor.min(url.len());
        while column > 0 && !url.is_char_boundary(column) {
            column -= 1;
        }
        self.url = url;
        self.url_editor = text_editor::Content::with_text(&self.url);
        self.url_editor.move_to(text_editor::Cursor {
            position: text_editor::Position { line: 0, column },
            selection: None,
        });
    }

    /// Capture the request fields for the undo history, with what `keeps`
    /// asks for.
    pub fn edit_snapshot(&self, keeps: Keeps) -> EditSnapshot {
        EditSnapshot {
            url: self.url.clone(),
            method: self.method.clone(),
            params: self.params.clone(),
            headers: self.headers.clone(),
            auth_type: self.auth_type.clone(),
            bearer_token: self.bearer_token.clone(),
            basic_user: self.basic_user.clone(),
            basic_pass: self.basic_pass.clone(),
            api_key_name: self.api_key_name.clone(),
            api_key_value: self.api_key_value.clone(),
            api_key_location: self.api_key_location,
            cookie_string: self.cookie_string.clone(),
            jwt_secret: self.jwt_secret.clone(),
            jwt_subject: self.jwt_subject.clone(),
            jwt_algo: self.jwt_algo.clone(),
            wsse_username: self.wsse_username.clone(),
            wsse_password: self.wsse_password.clone(),
            digest_username: self.digest_username.clone(),
            digest_password: self.digest_password.clone(),
            ntlm_username: self.ntlm_username.clone(),
            ntlm_password: self.ntlm_password.clone(),
            ntlm_domain: self.ntlm_domain.clone(),
            oauth2_grant: self.oauth2_grant,
            oauth2_authorization_url: self.oauth2_authorization_url.clone(),
            oauth2_access_token_url: self.oauth2_access_token_url.clone(),
            oauth2_refresh_token_url: self.oauth2_refresh_token_url.clone(),
            oauth2_client_id: self.oauth2_client_id.clone(),
            oauth2_client_secret: self.oauth2_client_secret.clone(),
            oauth2_scope: self.oauth2_scope.clone(),
            oauth2_username: self.oauth2_username.clone(),
            oauth2_password: self.oauth2_password.clone(),
            oauth2_redirect_uri: self.oauth2_redirect_uri.clone(),
            oauth2_token_id: self.oauth2_token_id.clone(),
            oauth2_token_placement: self.oauth2_token_placement,
            oauth2_token_prefix: self.oauth2_token_prefix.clone(),
            oauth2_token_param: self.oauth2_token_param.clone(),
            oauth2_auto_fetch: self.oauth2_auto_fetch,
            oauth2_auto_refresh: self.oauth2_auto_refresh,
            oauth2_access_token: self.oauth2_access_token.clone(),
            oauth2_refresh_token: self.oauth2_refresh_token.clone(),
            oauth2_expires_at: self.oauth2_expires_at,
            oauth2_extra_params: self.oauth2_extra_params.clone(),
            aws_access_key_id: self.aws_access_key_id.clone(),
            aws_secret_access_key: self.aws_secret_access_key.clone(),
            aws_session_token: self.aws_session_token.clone(),
            aws_region: self.aws_region.clone(),
            aws_service: self.aws_service.clone(),
            aws_profile_name: self.aws_profile_name.clone(),
            body_type: self.body_type.clone(),
            graphql_operation: self.graphql_operation.clone(),
            form_fields: (keeps != Keeps::Fields).then(|| self.form_fields.clone()),
            body: (keeps == Keeps::Body).then(|| {
                Box::new(BodySnapshot {
                    text: self.body_editor.content(),
                    graphql_variables: self.graphql_variables_editor.content(),
                })
            }),
            timeout_ms: self.timeout_ms,
            timeout_text: self.timeout_text.clone(),
            follow_redirects: self.follow_redirects,
            max_redirects: self.max_redirects,
            max_redirects_text: self.max_redirects_text.clone(),
            encode_url: self.encode_url,
            accept_invalid_certs: self.accept_invalid_certs,
            request_vars: self.request_vars.clone(),
            tags_text: self.tags_text.clone(),
        }
    }

    /// Restore a checkpoint and return one of the state it replaced, for the
    /// opposite stack. Form rows and body text are swapped only if the
    /// checkpoint kept them.
    pub fn restore_edit(&mut self, s: EditSnapshot) -> EditSnapshot {
        use std::mem::replace;
        let body_type = replace(&mut self.body_type, s.body_type);
        let form_fields = s.form_fields.map(|form| replace(&mut self.form_fields, form));
        if form_fields.is_some() {
            self.resync_form_viewers();
        }
        let body = s.body.map(|body| Box::new(self.swap_body(*body)));
        if body.is_none() && body_type != self.body_type {
            self.body_editor.set_syntax(body_syntax(&self.body_type));
        }
        let replaced = EditSnapshot {
            url: replace(&mut self.url, s.url),
            method: replace(&mut self.method, s.method),
            params: replace(&mut self.params, s.params),
            headers: replace(&mut self.headers, s.headers),
            auth_type: replace(&mut self.auth_type, s.auth_type),
            bearer_token: replace(&mut self.bearer_token, s.bearer_token),
            basic_user: replace(&mut self.basic_user, s.basic_user),
            basic_pass: replace(&mut self.basic_pass, s.basic_pass),
            api_key_name: replace(&mut self.api_key_name, s.api_key_name),
            api_key_value: replace(&mut self.api_key_value, s.api_key_value),
            api_key_location: replace(&mut self.api_key_location, s.api_key_location),
            cookie_string: replace(&mut self.cookie_string, s.cookie_string),
            jwt_secret: replace(&mut self.jwt_secret, s.jwt_secret),
            jwt_subject: replace(&mut self.jwt_subject, s.jwt_subject),
            jwt_algo: replace(&mut self.jwt_algo, s.jwt_algo),
            wsse_username: replace(&mut self.wsse_username, s.wsse_username),
            wsse_password: replace(&mut self.wsse_password, s.wsse_password),
            digest_username: replace(&mut self.digest_username, s.digest_username),
            digest_password: replace(&mut self.digest_password, s.digest_password),
            ntlm_username: replace(&mut self.ntlm_username, s.ntlm_username),
            ntlm_password: replace(&mut self.ntlm_password, s.ntlm_password),
            ntlm_domain: replace(&mut self.ntlm_domain, s.ntlm_domain),
            oauth2_grant: replace(&mut self.oauth2_grant, s.oauth2_grant),
            oauth2_authorization_url: replace(
                &mut self.oauth2_authorization_url,
                s.oauth2_authorization_url,
            ),
            oauth2_access_token_url: replace(
                &mut self.oauth2_access_token_url,
                s.oauth2_access_token_url,
            ),
            oauth2_refresh_token_url: replace(
                &mut self.oauth2_refresh_token_url,
                s.oauth2_refresh_token_url,
            ),
            oauth2_client_id: replace(&mut self.oauth2_client_id, s.oauth2_client_id),
            oauth2_client_secret: replace(
                &mut self.oauth2_client_secret,
                s.oauth2_client_secret,
            ),
            oauth2_scope: replace(&mut self.oauth2_scope, s.oauth2_scope),
            oauth2_username: replace(&mut self.oauth2_username, s.oauth2_username),
            oauth2_password: replace(&mut self.oauth2_password, s.oauth2_password),
            oauth2_redirect_uri: replace(&mut self.oauth2_redirect_uri, s.oauth2_redirect_uri),
            oauth2_token_id: replace(&mut self.oauth2_token_id, s.oauth2_token_id),
            oauth2_token_placement: replace(
                &mut self.oauth2_token_placement,
                s.oauth2_token_placement,
            ),
            oauth2_token_prefix: replace(&mut self.oauth2_token_prefix, s.oauth2_token_prefix),
            oauth2_token_param: replace(&mut self.oauth2_token_param, s.oauth2_token_param),
            oauth2_auto_fetch: replace(&mut self.oauth2_auto_fetch, s.oauth2_auto_fetch),
            oauth2_auto_refresh: replace(&mut self.oauth2_auto_refresh, s.oauth2_auto_refresh),
            oauth2_access_token: replace(&mut self.oauth2_access_token, s.oauth2_access_token),
            oauth2_refresh_token: replace(
                &mut self.oauth2_refresh_token,
                s.oauth2_refresh_token,
            ),
            oauth2_expires_at: replace(&mut self.oauth2_expires_at, s.oauth2_expires_at),
            oauth2_extra_params: replace(
                &mut self.oauth2_extra_params,
                s.oauth2_extra_params,
            ),
            aws_access_key_id: replace(&mut self.aws_access_key_id, s.aws_access_key_id),
            aws_secret_access_key: replace(
                &mut self.aws_secret_access_key,
                s.aws_secret_access_key,
            ),
            aws_session_token: replace(&mut self.aws_session_token, s.aws_session_token),
            aws_region: replace(&mut self.aws_region, s.aws_region),
            aws_service: replace(&mut self.aws_service, s.aws_service),
            aws_profile_name: replace(&mut self.aws_profile_name, s.aws_profile_name),
            body_type,
            graphql_operation: replace(&mut self.graphql_operation, s.graphql_operation),
            form_fields,
            body,
            timeout_ms: replace(&mut self.timeout_ms, s.timeout_ms),
            timeout_text: replace(&mut self.timeout_text, s.timeout_text),
            follow_redirects: replace(&mut self.follow_redirects, s.follow_redirects),
            max_redirects: replace(&mut self.max_redirects, s.max_redirects),
            max_redirects_text: replace(&mut self.max_redirects_text, s.max_redirects_text),
            encode_url: replace(&mut self.encode_url, s.encode_url),
            accept_invalid_certs: replace(
                &mut self.accept_invalid_certs,
                s.accept_invalid_certs,
            ),
            request_vars: replace(&mut self.request_vars, s.request_vars),
            tags_text: replace(&mut self.tags_text, s.tags_text),
        };
        self.url_editor = text_editor::Content::with_text(&self.url);
        self.refresh_body_json_error();
        replaced
    }

    fn swap_body(&mut self, body: BodySnapshot) -> BodySnapshot {
        // A format of the body being swapped out must not land on this one.
        self.jobs.cancel(JobKind::Format);
        let replaced = BodySnapshot {
            text: self.body_editor.content(),
            graphql_variables: self.graphql_variables_editor.content(),
        };
        self.reset_body_editor(&body.text);
        self.graphql_variables_editor = make_code_editor(&body.graphql_variables, "json");
        replaced
    }

    /// Shows restored form rows in the expanded editors still open on them.
    fn resync_form_viewers(&mut self) {
        let fields = &self.form_fields;
        self.form_viewers.retain(|id, viewer| match fields.iter().find(|f| &f.id == id) {
            Some(field) => {
                viewer.show_page(&field.value, viewer.page());
                true
            }
            None => false,
        });
    }

    /// Push the current state, with what `keeps` asks for, onto the undo
    /// stack (capped) and clear the redo stack.
    pub fn checkpoint(&mut self, keeps: Keeps) {
        self.push_checkpoint(self.edit_snapshot(keeps));
    }

    /// Whether any step, either way, would restore body text: body edits
    /// then need steps of their own, or undoing an import would take them
    /// along.
    pub fn history_restores_body(&self) -> bool {
        self.undo.iter().chain(&self.redo).any(EditSnapshot::keeps_body)
    }

    /// Undoes (or, `forward`, redoes) the newest step that still changes
    /// something, dropping the ones that would restore what the tab already
    /// holds. Returns whether one was taken.
    pub fn step_history(&mut self, forward: bool) -> bool {
        loop {
            let Some(step) = (if forward { self.redo.pop() } else { self.undo.pop() }) else {
                return false;
            };
            if self.edit_snapshot(step.keeps()) == step {
                continue;
            }
            let replaced = self.restore_edit(step);
            if forward { self.undo.push(replaced) } else { self.redo.push(replaced) }
            self.last_edit = None;
            return true;
        }
    }

    /// Pushes `checkpoint`, dropping the oldest ones past the entry and byte
    /// budgets. The newest is always kept, however large.
    fn push_checkpoint(&mut self, checkpoint: EditSnapshot) {
        self.undo.push(checkpoint);
        let mut held: usize = self.undo.iter().map(EditSnapshot::bytes).sum();
        let mut dropped = 0;
        while self.undo.len() - dropped > 1 && (self.undo.len() - dropped > UNDO_ENTRIES || held > UNDO_BYTES) {
            held -= self.undo[dropped].bytes();
            dropped += 1;
        }
        self.undo.drain(..dropped);
        self.redo.clear();
    }

    /// Replaces `script_logs` wholesale and rebuilds `console_editor` to match.
    pub fn set_script_logs(&mut self, logs: Vec<rustman_core::script::ScriptLog>) {
        self.script_logs = logs;
        self.rebuild_console();
    }

    /// Appends to `script_logs` (e.g. a test script's logs on top of a
    /// pre-request script's) and rebuilds `console_editor` to match.
    pub fn extend_script_logs(&mut self, logs: Vec<rustman_core::script::ScriptLog>) {
        self.script_logs.extend(logs);
        self.rebuild_console();
    }

    fn rebuild_console(&mut self) {
        self.console_editor = text_editor::Content::with_text(&super::console::shown_text(&self.script_logs));
    }

    /// Clears the rich preview and HTML mode derived from the previous
    /// response. Called whenever a tab gets a different response, so a new
    /// body never renders with the old one's preview or view mode.
    pub fn reset_response_preview(&mut self) {
        self.response_preview = ResponsePreview::None;
        self.html_preview = None;
        self.html_view = crate::message::HtmlViewMode::default();
    }

    /// Show the headers of an SSE response; its body will arrive as events
    /// appended through [`Self::append_sse_text`].
    pub fn start_sse_response(&mut self, resp: HttpResponse, timeout_ms: u64) {
        self.set_response(resp, timeout_ms);
        self.set_viewer_content(String::new(), false);
        self.reset_response_preview();
        self.viewer_processing = false;
    }

    /// Append streamed SSE text to the response body and the viewer without
    /// rebuilding the whole viewer. A reader on the last page follows the
    /// tail; one reading an earlier page stays there.
    pub fn append_sse_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(resp) = self.response.as_mut() {
            resp.body.push_str(text);
            resp.body_size = resp.body.len();
        }
        let was_on_last = self.viewer_page + 1 >= self.viewer_page_count();
        let old_page = self.viewer_page;
        let old_span = self.viewer_page_span();
        self.viewer_full.push_str(text);
        self.extend_viewer_pages();
        let last_page = self.viewer_page_count() - 1;
        let page = if was_on_last {
            last_page
        } else {
            old_page.min(last_page)
        };
        let new_span = self.page_span(page);
        if page != old_page || new_span != old_span {
            self.show_viewer_page(page);
        } else if self.viewer_page_count() > 1 {
            self.response_truncated_bytes = Some(self.viewer_full.len());
        }
        self.viewer_search.content_changed(&self.viewer_full);
        let elapsed = self
            .sent
            .as_ref()
            .map_or_else(Default::default, |s| s.started.elapsed());
        if let Some(resp) = self.response.as_ref() {
            self.response_view = Some(ResponseView::of(resp, self.sent.as_ref(), elapsed, 0));
        }
    }

    /// Extend `viewer_page_starts` after text was appended to `viewer_full`.
    /// Earlier page boundaries don't move; only the last page can grow and
    /// new pages can follow it.
    fn extend_viewer_pages(&mut self) {
        if self.viewer_page_starts.is_empty() {
            self.viewer_page_starts.push(0);
        }
        let mut start = *self
            .viewer_page_starts
            .last()
            .expect("viewer page starts is non-empty");
        loop {
            let end = page_end(&self.viewer_full, start);
            if end >= self.viewer_full.len() {
                break;
            }
            self.viewer_page_starts.push(end);
            start = end;
        }
    }

    fn page_span(&self, page: usize) -> (usize, usize) {
        let start = self
            .viewer_page_starts
            .get(page)
            .copied()
            .unwrap_or(0);
        let end = self
            .viewer_page_starts
            .get(page + 1)
            .copied()
            .unwrap_or(self.viewer_full.len());
        (start, end.min(self.viewer_full.len()))
    }

    pub fn set_viewer_content(&mut self, text: String, is_json: bool) {
        // Very large bodies must not go into the editor verbatim.
        //
        // The editor keeps one `VisualLine` per wrapped segment and sizes its
        // canvas at `total_visual_lines * line_height`. A 10 MB pretty-printed
        // JSON body is ~260k lines, i.e. a multi-million-pixel canvas and a
        // full re-wrap of every line on each layout change — which is what made
        // the editor freeze (or render blank) on large responses. So the full
        // text is kept in `viewer_full` and the editor holds one page at a
        // time; page navigation (not a bigger limit) is what makes the whole
        // body inspectable.
        self.viewer_full = text;
        self.viewer_full_is_json = is_json;
        self.viewer_page_starts = page_starts(&self.viewer_full);
        self.viewer_page = 0;
        self.viewer_search.content_changed(&self.viewer_full);
        self.show_viewer_page(0);
    }

    /// Number of viewer pages for the current body (1 when it fits a page).
    pub fn viewer_page_count(&self) -> usize {
        self.viewer_page_starts.len().max(1)
    }

    /// Byte range of the page the editor is currently showing, for "showing
    /// A of B" notes. Always within `viewer_full`.
    pub fn viewer_page_span(&self) -> (usize, usize) {
        self.page_span(self.viewer_page)
    }

    /// Show page `page` (clamped) in the editor.
    pub fn show_viewer_page(&mut self, page: usize) {
        let count = self.viewer_page_count();
        let page = page.min(count.saturating_sub(1));
        self.viewer_page = page;
        let (start, end) = self.viewer_page_span();
        // Copy the slice out first: rebuilding the editor below needs `&mut`.
        let (display, lines) = {
            let slice = &self.viewer_full[start..end];
            (slice.to_owned(), slice.lines().count().max(1))
        };
        self.response_truncated_bytes = if count > 1 {
            Some(self.viewer_full.len())
        } else {
            None
        };
        self.response_viewer_lines = lines;
        let syntax = if self.viewer_full_is_json {
            "json"
        } else {
            "txt"
        };
        self.response_editor = make_code_editor(&display, syntax);
    }

    /// Toggle the expanded editor for form field `id`. Expanding computes
    /// page starts once from the current value; preview-mode values have no
    /// inline input, so nothing outside the editor can mutate the value and
    /// stale those starts while it is open.
    pub fn toggle_form_expand(&mut self, id: &str) {
        let Some(field) = self.form_fields.iter().find(|f| f.id == id) else {
            return;
        };
        if self.form_viewers.remove(id).is_none() {
            self.form_viewers
                .insert(field.id.clone(), FormValueEditor::open(&field.value));
        }
    }

    /// Step the expanded viewer for field `id` one page, clamped. The page
    /// editor is rebuilt once per turn — never per frame — so interaction
    /// stays bounded no matter how large the value is.
    pub fn turn_form_page(&mut self, id: &str, next: bool) {
        let Some(field) = self.form_fields.iter().find(|f| f.id == id) else {
            return;
        };
        if let Some(viewer) = self.form_viewers.get_mut(id) {
            viewer.turn(&field.value, next);
        }
    }

    /// Forward an editor event to an expanded editor, writing content edits
    /// back into the field value. Returns the editor's task and whether the
    /// value changed (which marks the tab modified).
    pub fn update_form_viewer(
        &mut self,
        id: &str,
        message: &iced_code_editor::Message,
    ) -> (iced::Task<iced_code_editor::Message>, bool) {
        let Some(field) = self.form_fields.iter_mut().find(|f| f.id == id) else {
            return (iced::Task::none(), false);
        };
        let Some(viewer) = self.form_viewers.get_mut(id) else {
            return (iced::Task::none(), false);
        };
        let (task, changed) = viewer.update_editor(&mut field.value, message);
        if changed {
            self.modified = true;
        }
        (task, changed)
    }

    /// Drop an expanded viewer (called when its row is deleted).
    pub fn drop_form_expand(&mut self, id: &str) {
        self.form_viewers.remove(id);
    }

    pub fn reset_body_editor(&mut self, text: &str) {
        let syntax = body_syntax_for(&self.body_type, text);
        let indent = if self.body_indent_tabs {
            iced_code_editor::IndentStyle::Tab
        } else {
            iced_code_editor::IndentStyle::Spaces(4)
        };
        let mut ed = make_code_editor(text, syntax);
        ed.set_indent_style(indent);
        self.body_editor = ed;
        self.graphql.dismiss_completion();
        self.refresh_body_json_error();
    }

    /// Refresh the schema-aware completion popup at the query editor's
    /// current cursor. `include_empty_prefix` is set for an explicit
    /// completion request; typing only opens it once a name prefix exists.
    pub fn update_graphql_completion(&mut self, include_empty_prefix: bool) {
        self.graphql.completion = None;
        if self.body_type != BodyType::GraphQL {
            return;
        }
        let Some(schema) = self.graphql.schema.as_ref() else {
            return;
        };
        let (line, col) = self.body_editor.cursor_position();
        let query = self.body_editor.content();
        let Some(completion) = rustman_core::graphql::field_completions(schema, &query, line, col)
        else {
            return;
        };
        if completion.candidates.is_empty()
            || (!include_empty_prefix && completion.prefix.is_empty())
        {
            return;
        }
        self.graphql.completion = Some(crate::state::graphql::GraphQlCompletion {
            line,
            col,
            prefix: completion.prefix,
            replace_chars: completion.replace_chars,
            candidates: completion.candidates,
            selected: 0,
        });
    }

    /// Re-check the JSON body after its text or type changed, keeping
    /// `body_json_error` in step for the validator shown under the editor.
    pub fn refresh_body_json_error(&mut self) {
        self.body_json_error = if self.body_type == BodyType::Json {
            rustman_core::text::json_error(&self.body_editor.content())
        } else {
            None
        };
    }

    /// Replace the whole body as one undoable step: through the editor's edit
    /// history (select-all + paste), or for a body past
    /// [`BODY_PASTE_LIMIT`] by rebuilding the editor behind an undo
    /// checkpoint, as an import does.
    pub fn replace_body_text(&mut self, text: String) -> iced::Task<iced_code_editor::Message> {
        self.graphql.dismiss_completion();
        if text.is_empty() {
            self.reset_body_editor(&text);
            return iced::Task::none();
        }
        if text.len() > BODY_PASTE_LIMIT {
            self.checkpoint(Keeps::Body);
            self.last_edit = None;
            self.reset_body_editor(&text);
            return iced::Task::none();
        }
        // This path deliberately keeps the existing editor so the change stays
        // undoable — which also means it keeps the editor's *construction-time*
        // syntax. Re-evaluate it against the incoming text, or replacing a text
        // body with JSON (Format, curl import, a script setting the body) would
        // leave it tokenized as plain text.
        self.body_editor
            .set_syntax(body_syntax_for(&self.body_type, &text));
        let _ = self
            .body_editor
            .update(&iced_code_editor::Message::SelectAll);
        let task = self
            .body_editor
            .update(&iced_code_editor::Message::Paste(text));
        self.refresh_body_json_error();
        task
    }

    /// Re-applies the current palette to **every** code editor this tab owns.
    ///
    /// All of them must be included. This used to re-theme only `body_editor` and
    /// `response_editor`, so after a theme change the two Scripts-tab editors
    /// kept rendering with the previous palette — wrong background, gutter and
    /// selection colours — until the app was restarted and they were rebuilt
    /// from the persisted theme (issue #38).
    pub fn sync_editor_themes(&mut self) {
        let style = crate::ui::theme::Palette::code_editor_style();
        for editor in [
            &mut self.body_editor,
            &mut self.graphql_variables_editor,
            &mut self.response_editor,
            &mut self.pre_request_editor,
            &mut self.post_response_editor,
            &mut self.test_editor,
        ] {
            editor.set_theme(style);
        }
        for viewer in self.form_viewers.values_mut() {
            viewer.apply_theme(style);
        }
    }

    /// Re-applies the active font preset to every code editor this tab owns.
    pub fn sync_editor_fonts(&mut self) {
        let font = crate::ui::theme::mono();
        for editor in [
            &mut self.body_editor,
            &mut self.graphql_variables_editor,
            &mut self.response_editor,
            &mut self.pre_request_editor,
            &mut self.post_response_editor,
            &mut self.test_editor,
        ] {
            editor.set_font(font);
        }
        for viewer in self.form_viewers.values_mut() {
            viewer.apply_font(font);
        }
    }

    pub fn is_websocket(&self) -> bool {
        let u = self.url.trim_start().to_ascii_lowercase();
        u.starts_with("ws://") || u.starts_with("wss://")
    }

    pub fn from_saved(req: &SavedRequest) -> Self {
        let (url, params) = crate::domain::request::reconcile_url_params(&req.url, &req.params);
        let mut tab = Self {
            title: req.name.clone(),
            method: req.method.clone(),
            headers: req.headers.clone(),
            params,
            body_type: req.body_type.clone(),
            form_fields: req.form_data_fields.clone(),
            auth_type: req.auth_type.clone(),
            bearer_token: req.bearer_token.clone(),
            basic_user: req.basic_user.clone(),
            basic_pass: req.basic_pass.clone(),
            api_key_name: req.api_key_name.clone(),
            api_key_value: req.api_key_value.clone(),
            api_key_location: req.api_key_location,
            cookie_string: req.cookie_string.clone(),
            cookies: req.cookies.clone(),
            jwt_secret: req.jwt_secret.clone(),
            jwt_subject: req.jwt_subject.clone(),
            jwt_algo: req.jwt_algo.clone(),
            wsse_username: req.wsse_username.clone(),
            wsse_password: req.wsse_password.clone(),
            digest_username: req.digest_username.clone(),
            digest_password: req.digest_password.clone(),
            ntlm_username: req.ntlm_username.clone(),
            ntlm_password: req.ntlm_password.clone(),
            ntlm_domain: req.ntlm_domain.clone(),
            oauth2_grant: req.oauth2_grant,
            oauth2_authorization_url: req.oauth2_authorization_url.clone(),
            oauth2_access_token_url: req.oauth2_access_token_url.clone(),
            oauth2_refresh_token_url: req.oauth2_refresh_token_url.clone(),
            oauth2_client_id: req.oauth2_client_id.clone(),
            oauth2_client_secret: req.oauth2_client_secret.clone(),
            oauth2_scope: req.oauth2_scope.clone(),
            oauth2_username: req.oauth2_username.clone(),
            oauth2_password: req.oauth2_password.clone(),
            oauth2_redirect_uri: req.oauth2_redirect_uri.clone(),
            oauth2_token_id: req.oauth2_token_id.clone(),
            oauth2_token_placement: req.oauth2_token_placement,
            oauth2_token_prefix: req.oauth2_token_prefix.clone(),
            oauth2_token_param: req.oauth2_token_param.clone(),
            oauth2_auto_fetch: req.oauth2_auto_fetch,
            oauth2_auto_refresh: req.oauth2_auto_refresh,
            oauth2_access_token: req.oauth2_access_token.clone(),
            oauth2_refresh_token: req.oauth2_refresh_token.clone(),
            oauth2_expires_at: req.oauth2_expires_at,
            oauth2_extra_params: req.oauth2_extra_params.clone(),
            aws_access_key_id: req.aws_access_key_id.clone(),
            aws_secret_access_key: req.aws_secret_access_key.clone(),
            aws_session_token: req.aws_session_token.clone(),
            aws_region: req.aws_region.clone(),
            aws_service: req.aws_service.clone(),
            aws_profile_name: req.aws_profile_name.clone(),
            timeout_ms: req.timeout_ms,
            timeout_text: req.timeout_ms.map(|v| v.to_string()).unwrap_or_default(),
            follow_redirects: req.follow_redirects,
            max_redirects: req.max_redirects,
            max_redirects_text: req.max_redirects.map(|v| v.to_string()).unwrap_or_default(),
            encode_url: req.encode_url,
            accept_invalid_certs: req.accept_invalid_certs,
            request_vars: req.request_vars.clone(),
            tags_text: req.tags.join(", "),
            saved_group_id: req.group_id.clone(),
            saved_as: Some((req.collection_id.clone(), req.id.clone())),
            scope_collection_id: Some(req.collection_id.clone()),
            ..Self::from_parts(EditorText {
                url,
                body: &req.body,
                body_syntax: body_syntax_for(&req.body_type, &req.body),
                graphql_variables: &req.graphql_variables,
                graphql_operation: &req.graphql_operation,
                pre_request_script: &req.pre_request_script,
                post_response_script: &req.post_response_script,
                test_script: &req.test_script,
            })
        };
        tab.refresh_body_json_error();
        tab
    }

    /// A new, unlinked tab carrying a saved example's request snapshot. It
    /// keeps the collection and folder scope for variable resolution and
    /// collection settings, but Save asks where to put it instead of
    /// overwriting the request the example belongs to.
    pub fn from_example(
        request: &SavedRequest,
        snapshot: &crate::domain::collection::SavedRequestSnapshot,
    ) -> Self {
        let seed = snapshot.to_saved(
            uuid::Uuid::new_v4().to_string(),
            request.collection_id.clone(),
            request.group_id.clone(),
            request.name.clone(),
        );
        let mut tab = Self::from_saved(&seed);
        tab.saved_as = None;
        tab.revealed = true;
        tab.modified = false;
        tab
    }

    /// Shows `req` as saved in place of the request this tab edits. The tab
    /// itself stays: its id (which in-flight responses are routed by), the
    /// open panels, the response and its viewer, a live socket and running
    /// jobs.
    pub fn reload_saved(&mut self, req: &SavedRequest) {
        let old = std::mem::replace(self, Self::from_saved(req));
        self.id = old.id;
        self.active_request_tab = old.active_request_tab;
        self.active_response_tab = old.active_response_tab;
        self.response = old.response;
        self.response_view = old.response_view;
        self.sent = old.sent;
        self.failure_details_open = old.failure_details_open;
        self.revealed = old.revealed;
        self.is_loading = old.is_loading;
        self.body_indent_tabs = old.body_indent_tabs;
        self.response_editor = old.response_editor;
        self.response_viewer_lines = old.response_viewer_lines;
        self.response_truncated_bytes = old.response_truncated_bytes;
        self.viewer_full = old.viewer_full;
        self.viewer_page_starts = old.viewer_page_starts;
        self.html_preview = old.html_preview;
        self.html_view = old.html_view;
        self.viewer_page = old.viewer_page;
        self.viewer_search = old.viewer_search;
        self.viewer_full_is_json = old.viewer_full_is_json;
        self.viewer_processing = old.viewer_processing;
        self.response_preview = old.response_preview;
        self.test_results = old.test_results;
        self.script_error = old.script_error;
        self.script_logs = old.script_logs;
        self.console_editor = old.console_editor;
        self.ws = old.ws;
        self.sse = old.sse;
        self.jobs = old.jobs;
        self.jobs.cancel(JobKind::Format);
        self.graphql = old.graphql;
        self.show_basic_pass = old.show_basic_pass;
    }

    /// The tab a session snapshot describes, as it was when the app closed.
    pub fn from_snapshot(snap: TabSnapshot) -> Self {
        let (url, params) = crate::domain::request::reconcile_url_params(&snap.url, &snap.params);
        let body_syntax = body_syntax_for(&snap.body_type, &snap.body);
        let mut tab = Self {
            id: snap.id,
            title: snap.title,
            method: snap.method,
            headers: snap.headers,
            params,
            body_type: snap.body_type,
            form_fields: snap.form_fields,
            auth_type: snap.auth_type,
            bearer_token: snap.bearer_token,
            basic_user: snap.basic_user,
            basic_pass: snap.basic_pass,
            api_key_name: snap.api_key_name,
            api_key_value: snap.api_key_value,
            api_key_location: snap.api_key_location,
            cookie_string: snap.cookie_string,
            cookies: snap.cookies,
            jwt_secret: snap.jwt_secret,
            jwt_subject: snap.jwt_subject,
            jwt_algo: snap.jwt_algo,
            wsse_username: snap.wsse_username,
            wsse_password: snap.wsse_password,
            digest_username: snap.digest_username,
            digest_password: snap.digest_password,
            ntlm_username: snap.ntlm_username,
            ntlm_password: snap.ntlm_password,
            ntlm_domain: snap.ntlm_domain,
            oauth2_grant: snap.oauth2_grant,
            oauth2_authorization_url: snap.oauth2_authorization_url,
            oauth2_access_token_url: snap.oauth2_access_token_url,
            oauth2_refresh_token_url: snap.oauth2_refresh_token_url,
            oauth2_client_id: snap.oauth2_client_id,
            oauth2_client_secret: snap.oauth2_client_secret,
            oauth2_scope: snap.oauth2_scope,
            oauth2_username: snap.oauth2_username,
            oauth2_password: snap.oauth2_password,
            oauth2_redirect_uri: snap.oauth2_redirect_uri,
            oauth2_token_id: snap.oauth2_token_id,
            oauth2_token_placement: snap.oauth2_token_placement,
            oauth2_token_prefix: snap.oauth2_token_prefix,
            oauth2_token_param: snap.oauth2_token_param,
            oauth2_auto_fetch: snap.oauth2_auto_fetch,
            oauth2_auto_refresh: snap.oauth2_auto_refresh,
            oauth2_access_token: snap.oauth2_access_token,
            oauth2_refresh_token: snap.oauth2_refresh_token,
            oauth2_expires_at: snap.oauth2_expires_at,
            oauth2_extra_params: snap.oauth2_extra_params,
            aws_access_key_id: snap.aws_access_key_id,
            aws_secret_access_key: snap.aws_secret_access_key,
            aws_session_token: snap.aws_session_token,
            aws_region: snap.aws_region,
            aws_service: snap.aws_service,
            aws_profile_name: snap.aws_profile_name,
            timeout_ms: snap.timeout_ms,
            timeout_text: snap.timeout_ms.map(|v| v.to_string()).unwrap_or_default(),
            follow_redirects: snap.follow_redirects,
            max_redirects: snap.max_redirects,
            max_redirects_text: snap.max_redirects.map(|v| v.to_string()).unwrap_or_default(),
            encode_url: snap.encode_url,
            accept_invalid_certs: snap.accept_invalid_certs,
            request_vars: snap.request_vars,
            tags_text: snap.tags.join(", "),
            saved_group_id: snap.saved_group_id,
            scope_collection_id: snap.saved_as.as_ref().map(|(collection, _)| collection.clone()),
            saved_as: snap.saved_as,
            active_request_tab: snap.active_request_tab,
            active_response_tab: snap.active_response_tab,
            modified: snap.modified,
            ..Self::from_parts(EditorText {
                url,
                body: &snap.body,
                body_syntax,
                graphql_variables: &snap.graphql_variables,
                graphql_operation: &snap.graphql_operation,
                pre_request_script: &snap.pre_request_script,
                post_response_script: &snap.post_response_script,
                test_script: &snap.test_script,
            })
        };
        tab.refresh_body_json_error();
        tab
    }
}

/// What a new tab's editors open on.
struct EditorText<'a> {
    url: String,
    body: &'a str,
    body_syntax: &'a str,
    graphql_variables: &'a str,
    graphql_operation: &'a str,
    pre_request_script: &'a str,
    post_response_script: &'a str,
    test_script: &'a str,
}

impl EditorText<'static> {
    const EMPTY: Self = Self {
        url: String::new(),
        body: "",
        body_syntax: "json",
        graphql_variables: "",
        graphql_operation: "",
        pre_request_script: "",
        post_response_script: "",
        test_script: "",
    };
}

/// One expanded form-value editor: the current page into `starts`, plus the
/// code editor showing exactly that page.
///
/// The editor never holds the whole value — page turns rebuild it from the
/// current slice — so even a multi-megabyte value only ever costs one bounded
/// page. Edits write straight back into the field value (see
/// [`FormValueEditor::update_editor`]), so this is a real editor, not a
/// preview: what you type is what gets sent, saved and copied.
pub struct FormValueEditor {
    page: usize,
    starts: Vec<usize>,
    /// Byte length of the page the editor currently shows. Tracked instead
    /// of recomputed so the toolbar and write-back never scan the value.
    /// Refreshed on every page turn and every committed edit.
    current_len: usize,
    editor: CodeEditor,
}

impl FormValueEditor {
    /// Open `value` on its first page, computing page starts once.
    pub fn open(value: &str) -> Self {
        let starts = page_starts(value);
        let (start, end) = Self::span_for(&starts, 0, value);
        let page_text = value.get(start..end).unwrap_or("");
        // Plain text, not sniffed: this is an arbitrary payload, and syntax
        // highlighting would tokenize up to a page for no editing benefit.
        Self {
            page: 0,
            starts,
            current_len: page_text.len(),
            editor: make_code_editor(page_text, "txt"),
        }
    }

    /// Current page, zero-based.
    pub fn page(&self) -> usize {
        self.page
    }

    /// Number of pages (always at least one, even for an empty value).
    ///
    /// Derived from the last page turn, so it can lag the value by edits
    /// made since: cosmetic only, and the next turn recomputes it. Page
    /// turns (not a bigger limit) are what keep every byte reachable.
    pub fn page_count(&self) -> usize {
        self.starts.len().max(1)
    }

    /// Byte range of the current page within `value`, for display sizes.
    /// Clamped defensively; the UI never slices with it.
    pub fn page_span(&self, value: &str) -> (usize, usize) {
        let start = self
            .starts
            .get(self.page)
            .copied()
            .unwrap_or(0)
            .min(value.len());
        let end = start.saturating_add(self.current_len).min(value.len());
        (start, end)
    }

    fn span_for(starts: &[usize], page: usize, value: &str) -> (usize, usize) {
        let page = page.min(starts.len().max(1) - 1);
        let start = starts.get(page).copied().unwrap_or(0).min(value.len());
        let end = starts
            .get(page + 1)
            .copied()
            .unwrap_or(value.len())
            .clamp(start, value.len());
        (start, end)
    }

    /// Show page `page` (clamped), rebuilding the editor for that slice.
    ///
    /// Page starts are recomputed from the value first: edits change page
    /// lengths, so a table from before the edits would mis-slice. The value
    /// itself is always current (every committed edit splices it at once),
    /// so recomputing here — once per turn, never per frame or keystroke —
    /// is both cheap and exact.
    pub fn show_page(&mut self, value: &str, page: usize) {
        self.starts = page_starts(value);
        self.page = page.min(self.page_count() - 1);
        let (start, end) = Self::span_for(&self.starts, self.page, value);
        let page_text = value.get(start..end).unwrap_or("");
        self.current_len = page_text.len();
        self.editor = make_code_editor(page_text, "txt");
    }

    /// Step one page forward or back, clamped at the ends.
    pub fn turn(&mut self, value: &str, next: bool) {
        let last = self.page_count() - 1;
        let page = if next {
            (self.page + 1).min(last)
        } else {
            self.page.saturating_sub(1)
        };
        self.show_page(value, page);
    }

    /// The editor rendering the current page.
    pub fn editor(&self) -> &CodeEditor {
        &self.editor
    }

    /// Forward an editor event, writing content edits back into the field
    /// value. Returns the editor's task and whether the value changed.
    ///
    /// Write-back splices only the current page slice, so a keystroke costs
    /// one page, not the whole value. The span comes from the tracked page
    /// start/length (both refreshed on every turn and commit), and the
    /// splice range is re-validated as a char boundary first — with
    /// `panic = "abort"` a mid-character slice would kill the app, so a
    /// stale table resyncs instead of slicing.
    pub fn update_editor(
        &mut self,
        value: &mut String,
        message: &iced_code_editor::Message,
    ) -> (iced::Task<iced_code_editor::Message>, bool) {
        let task = self.editor.update(message);
        if !editor_message_edits_content(message) {
            return (task, false);
        }
        let Some((start, end)) = self.write_span(value) else {
            // The table disagrees with the value (only possible if the value
            // changed behind the viewer's back): rebuild from the value
            // rather than risk a bad splice. Nothing is lost — the value
            // itself is untouched.
            self.show_page(value, self.page);
            return (iced::Task::none(), false);
        };
        let new_page = self.editor.content();
        if value.get(start..end) == Some(new_page.as_str()) {
            return (task, false);
        }
        value.replace_range(start..end, &new_page);
        self.current_len = new_page.len();
        (task, true)
    }

    /// The splice range for the current page, or `None` when the cached
    /// table no longer lines up with the value.
    fn write_span(&self, value: &str) -> Option<(usize, usize)> {
        let start = *self.starts.get(self.page)?;
        let end = start.checked_add(self.current_len)?;
        if end > value.len() || !value.is_char_boundary(start) || !value.is_char_boundary(end) {
            return None;
        }
        Some((start, end))
    }

    fn apply_theme(&mut self, style: iced_code_editor::Style) {
        self.editor.set_theme(style);
    }

    fn apply_font(&mut self, font: iced::Font) {
        self.editor.set_font(font);
    }

    fn invalidate(&mut self) {
        self.editor.invalidate_render_cache();
    }
}

/// Returns `true` when a code-editor message changes buffer content (insert,
/// delete, paste, undo/redo, etc.). Navigation, scrolling, focus, selection
/// and search messages do NOT count — they shouldn't mark the request as
/// modified.
pub fn editor_message_edits_content(message: &iced_code_editor::Message) -> bool {
    use iced_code_editor::Message as EditorMessage;

    matches!(
        message,
        EditorMessage::CharacterInput(_)
            | EditorMessage::Backspace
            | EditorMessage::Delete
            | EditorMessage::Enter
            | EditorMessage::Tab
            | EditorMessage::Paste(_)
            | EditorMessage::Cut
            | EditorMessage::DeleteSelection
            | EditorMessage::Undo
            | EditorMessage::Redo
            | EditorMessage::MoveLineUp
            | EditorMessage::MoveLineDown
            | EditorMessage::ToggleComment
            | EditorMessage::DuplicateLineDown
            | EditorMessage::DuplicateLineUp
            | EditorMessage::ReplaceNext
            | EditorMessage::ReplaceAll
            | EditorMessage::ImeCommit(_)
    )
}

/// Byte offsets where each viewer page starts (first is always 0), so the
/// editor can show any slice of a large body without holding it all.
///
/// Each page covers at most `VIEWER_PAGE_BYTES` bytes *and* at most
/// `VIEWER_PAGE_LINES` lines — whichever binds first — so both freeze
/// vectors (one giant wrapped line, or a flood of tiny lines) stay bounded.
/// Pages tile contiguously: nothing is skipped between them.
///
/// Always cuts on a `char` boundary — slicing a `str` by a byte index that
/// lands inside a multi-byte UTF-8 sequence panics, and with `panic = "abort"`
/// that would take the whole app down on any non-ASCII response.
pub fn page_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    let mut start = 0;
    while start < text.len() {
        let end = page_end(text, start);
        if end >= text.len() {
            break;
        }
        starts.push(end);
        start = end;
    }
    starts
}

/// End offset of the page starting at `start`: at most `VIEWER_PAGE_BYTES`
/// ahead and at most `VIEWER_PAGE_LINES` newlines in. Always a `char`
/// boundary, always past `start` (when `start` is inside the text).
fn page_end(text: &str, start: usize) -> usize {
    let end = floor_char_boundary(text, (start + VIEWER_PAGE_BYTES).min(text.len()));
    // Newlines are single bytes that can never hide inside a multi-byte
    // sequence, so these byte offsets are always char boundaries — and byte
    // scanning is far cheaper than decoding chars.
    let mut seen = 0usize;
    for (j, &b) in text.as_bytes()[start..end].iter().enumerate() {
        if b == b'\n' {
            seen += 1;
            if seen > VIEWER_PAGE_LINES {
                return start + j;
            }
        }
    }
    end
}

/// Largest `char` boundary in `text` at or below `byte` (`byte` is clamped
/// into range first, so this never panics).
fn floor_char_boundary(text: &str, byte: usize) -> usize {
    let mut candidate = byte.min(text.len());
    while candidate > 0 && !text.is_char_boundary(candidate) {
        candidate -= 1;
    }
    candidate
}

/// Syntax token for a given body type.
pub fn body_syntax(body_type: &BodyType) -> &'static str {
    match body_type {
        BodyType::Json => "json",
        BodyType::Xml => "xml",
        // GraphQL has no syntax in the editor's default set, and its queries
        // are brace-delimited — plain text is the honest answer here.
        _ => "txt",
    }
}

/// Syntax token for a body, preferring what the content actually looks like.
///
/// The declared body type is often out of step with the buffer: a request saved
/// or imported with type `None`/`Text` frequently holds JSON, and until the user
/// happens to flip the picker it would be tokenized as plain text — pasted JSON
/// showing up with no highlighting at all. Sniffing the content means
/// highlighting follows what is really there, while the declared type still
/// decides how the request is *sent*.
pub fn body_syntax_for(body_type: &BodyType, content: &str) -> &'static str {
    let declared = body_syntax(body_type);
    if declared != "txt" {
        declared
    } else if looks_like_json_body(body_type, content) {
        "json"
    } else {
        "txt"
    }
}

/// Whether content-based JSON detection applies. A GraphQL query is itself
/// brace-delimited (`{ me { id } }`), so sniffing there would tokenize every
/// query as JSON.
pub fn looks_like_json_body(body_type: &BodyType, content: &str) -> bool {
    !matches!(body_type, BodyType::GraphQL) && has_json_shape(content)
}

/// Cheap structural check for JSON: does the text start with `{`/`[` and end
/// with the matching bracket?
///
/// Deliberately not a full parse — this runs while the user is mid-edit, when
/// the body is usually *invalid* JSON, and it should still be highlighted as
/// JSON. Only the outermost shape is considered.
pub fn has_json_shape(content: &str) -> bool {
    let trimmed = content.trim();
    matches!(
        (trimmed.as_bytes().first(), trimmed.as_bytes().last()),
        (Some(b'{'), Some(b'}')) | (Some(b'['), Some(b']'))
    )
}

/// Create a themed CodeEditor for the given content and syntax.
pub fn make_code_editor(content: &str, syntax: &str) -> CodeEditor {
    use crate::ui::theme::{mono, Palette};
    let mut ed = CodeEditor::new(content, syntax);
    ed.set_theme(Palette::code_editor_style());
    ed.set_font(mono());
    ed.set_font_size(crate::ui::theme::TEXT_MD, true);
    ed.set_line_height(crate::ui::theme::EDITOR_LINE_HEIGHT);
    ed.set_indent_style(iced_code_editor::IndentStyle::Spaces(4));
    ed.set_show_whitespace(false);
    ed.set_fold_markers(iced_code_editor::FoldMarkers::OnGutterHover);
    ed.set_fold_marker_position(iced_code_editor::FoldMarkerPosition::BeforeLineNumbers);
    ed.set_gutter_layout(iced_code_editor::GutterLayout {
        width: crate::ui::theme::GUTTER_WIDTH,
        number_size: crate::ui::theme::GUTTER_NUMBER_SIZE,
        number_right_padding: crate::ui::theme::GUTTER_NUMBER_PADDING,
    });
    ed.set_content_padding(crate::ui::theme::EDITOR_PADDING, crate::ui::theme::EDITOR_PADDING);
    ed
}

pub struct TabManager {
    pub tabs: Vec<RequestTabState>,
    pub active: usize,
}

impl Default for TabManager {
    fn default() -> Self {
        Self {
            tabs: vec![RequestTabState::new()],
            active: 0,
        }
    }
}

impl TabManager {
    pub fn active_tab(&self) -> &RequestTabState {
        &self.tabs[self.active]
    }

    pub fn active_tab_mut(&mut self) -> &mut RequestTabState {
        &mut self.tabs[self.active]
    }

    /// The open tab with `id`, for results that arrive after the user may
    /// have switched tabs or closed this one.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut RequestTabState> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// Adds `tab` as the active tab. While the workspace is still on the
    /// Start card, its lone placeholder tab is replaced instead of left
    /// behind as a second "New Request" tab.
    pub fn add_tab(&mut self, tab: RequestTabState) {
        if self.shows_start() {
            self.tabs[0] = tab;
            self.active = 0;
        } else {
            self.tabs.push(tab);
            self.active = self.tabs.len() - 1;
        }
    }

    /// A new tab the user asked for, so it is revealed at once.
    pub fn new_tab(&mut self) {
        let mut tab = RequestTabState::new();
        tab.revealed = true;
        self.add_tab(tab);
    }

    /// The workspace is a single untouched tab: show the Start card in
    /// place of the tab chip, the URL row and the panes.
    pub fn shows_start(&self) -> bool {
        matches!(self.tabs.as_slice(), [tab] if tab.is_pristine() && !tab.revealed)
    }

    /// Mark the active tab as worked with.
    pub fn reveal_active(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.revealed = true;
        }
    }

    /// Closes the tab at `idx`, keeping the active tab active. Closing the
    /// last tab leaves a fresh one.
    pub fn close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            self.tabs[0] = RequestTabState::new();
            return;
        }
        self.tabs.remove(idx);
        if idx < self.active || self.active == self.tabs.len() {
            self.active -= 1;
        }
    }

    /// Closes the tab with `id`, if it is still open.
    pub fn close(&mut self, id: &str) {
        if let Some(idx) = self.tabs.iter().position(|t| t.id == id) {
            self.close_tab(idx);
        }
    }

    pub fn switch_to(&mut self, idx: usize) {
        if idx < self.tabs.len() {
            self.active = idx;
            // Belt-and-suspenders redraw: this tab's editors may not have
            // been drawn since a viewport change (window resize, panel
            // split drag) while it wasn't visible, so force a clean render
            // now rather than trusting whatever was last cached.
            let tab = &mut self.tabs[idx];
            tab.body_editor.invalidate_render_cache();
            tab.response_editor.invalidate_render_cache();
            tab.pre_request_editor.invalidate_render_cache();
            tab.post_response_editor.invalidate_render_cache();
            tab.test_editor.invalidate_render_cache();
            for viewer in tab.form_viewers.values_mut() {
                viewer.invalidate();
            }
        }
    }

    pub fn open_request(&mut self, req: &SavedRequest) {
        let req_id = &req.id;
        if let Some(idx) = self
            .tabs
            .iter()
            .position(|t| t.saved_as.as_ref().map(|(_, id)| id) == Some(req_id))
        {
            self.active = idx;
        } else {
            self.add_tab(RequestTabState::from_saved(req));
        }
        self.reveal_active();
    }
}

// ── Serialisable snapshot for session persistence ─────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabSnapshot {
    pub id: String,
    pub title: String,
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<KeyValue>,
    pub params: Vec<KeyValue>,
    pub body_type: BodyType,
    pub body: String,
    #[serde(default)]
    pub graphql_variables: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub graphql_operation: String,
    pub form_fields: Vec<FormField>,
    pub auth_type: AuthType,
    pub bearer_token: String,
    pub basic_user: String,
    pub basic_pass: String,
    pub api_key_name: String,
    pub api_key_value: String,
    pub api_key_location: ApiKeyLocation,
    pub cookie_string: String,
    #[serde(default)]
    pub cookies: Vec<KeyValue>,
    #[serde(default)]
    pub jwt_secret: String,
    #[serde(default)]
    pub jwt_subject: String,
    #[serde(default = "default_jwt_algo")]
    pub jwt_algo: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub wsse_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub wsse_password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub digest_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub digest_password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_domain: String,
    #[serde(default, skip_serializing_if = "is_default_grant")]
    pub oauth2_grant: OAuth2Grant,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_authorization_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_access_token_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_refresh_token_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_client_secret: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_scope: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_redirect_uri: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_token_id: String,
    #[serde(default, skip_serializing_if = "is_default_placement")]
    pub oauth2_token_placement: TokenPlacement,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_token_prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_token_param: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oauth2_auto_fetch: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub oauth2_auto_refresh: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_access_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth2_refresh_token: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub oauth2_expires_at: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oauth2_extra_params: Vec<KeyValue>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_access_key_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_secret_access_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_session_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_region: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_service: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aws_profile_name: String,
    pub pre_request_script: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub post_response_script: String,
    pub test_script: String,
    pub saved_as: Option<(String, String)>,
    #[serde(default)]
    pub active_request_tab: crate::message::RequestTab,
    #[serde(default)]
    pub active_response_tab: crate::message::ResponseTab,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub modified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_redirects: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_redirects: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encode_url: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_invalid_certs: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub request_vars: Vec<rustman_core::domain::environment::EnvVariable>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

fn default_jwt_algo() -> String {
    "HS256".to_owned()
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_grant(grant: &OAuth2Grant) -> bool {
    *grant == OAuth2Grant::default()
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_placement(placement: &TokenPlacement) -> bool {
    *placement == TokenPlacement::default()
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

impl From<&RequestTabState> for TabSnapshot {
    fn from(t: &RequestTabState) -> Self {
        Self {
            id: t.id.clone(),
            title: t.title.clone(),
            method: t.method.clone(),
            url: t.url.clone(),
            headers: t.headers.clone(),
            params: t.params.clone(),
            body_type: t.body_type.clone(),
            body: t.body_editor.content(),
            graphql_variables: t.graphql_variables_editor.content(),
            graphql_operation: t.graphql_operation.clone(),
            form_fields: t.form_fields.clone(),
            auth_type: t.auth_type.clone(),
            bearer_token: t.bearer_token.clone(),
            basic_user: t.basic_user.clone(),
            basic_pass: t.basic_pass.clone(),
            api_key_name: t.api_key_name.clone(),
            api_key_value: t.api_key_value.clone(),
            api_key_location: t.api_key_location,
            cookie_string: t.cookie_string.clone(),
            cookies: t.cookies.clone(),
            jwt_secret: t.jwt_secret.clone(),
            jwt_subject: t.jwt_subject.clone(),
            jwt_algo: t.jwt_algo.clone(),
            wsse_username: t.wsse_username.clone(),
            wsse_password: t.wsse_password.clone(),
            digest_username: t.digest_username.clone(),
            digest_password: t.digest_password.clone(),
            ntlm_username: t.ntlm_username.clone(),
            ntlm_password: t.ntlm_password.clone(),
            ntlm_domain: t.ntlm_domain.clone(),
            oauth2_grant: t.oauth2_grant,
            oauth2_authorization_url: t.oauth2_authorization_url.clone(),
            oauth2_access_token_url: t.oauth2_access_token_url.clone(),
            oauth2_refresh_token_url: t.oauth2_refresh_token_url.clone(),
            oauth2_client_id: t.oauth2_client_id.clone(),
            oauth2_client_secret: t.oauth2_client_secret.clone(),
            oauth2_scope: t.oauth2_scope.clone(),
            oauth2_username: t.oauth2_username.clone(),
            oauth2_password: t.oauth2_password.clone(),
            oauth2_redirect_uri: t.oauth2_redirect_uri.clone(),
            oauth2_token_id: t.oauth2_token_id.clone(),
            oauth2_token_placement: t.oauth2_token_placement,
            oauth2_token_prefix: t.oauth2_token_prefix.clone(),
            oauth2_token_param: t.oauth2_token_param.clone(),
            oauth2_auto_fetch: t.oauth2_auto_fetch,
            oauth2_auto_refresh: t.oauth2_auto_refresh,
            oauth2_access_token: t.oauth2_access_token.clone(),
            oauth2_refresh_token: t.oauth2_refresh_token.clone(),
            oauth2_expires_at: t.oauth2_expires_at,
            oauth2_extra_params: t.oauth2_extra_params.clone(),
            aws_access_key_id: t.aws_access_key_id.clone(),
            aws_secret_access_key: t.aws_secret_access_key.clone(),
            aws_session_token: t.aws_session_token.clone(),
            aws_region: t.aws_region.clone(),
            aws_service: t.aws_service.clone(),
            aws_profile_name: t.aws_profile_name.clone(),
            pre_request_script: t.pre_request_editor.content(),
            post_response_script: t.post_response_editor.content(),
            test_script: t.test_editor.content(),
            saved_as: t.saved_as.clone(),
            active_request_tab: t.active_request_tab.clone(),
            active_response_tab: t.active_response_tab.clone(),
            modified: t.modified,
            timeout_ms: t.timeout_ms,
            follow_redirects: t.follow_redirects,
            max_redirects: t.max_redirects,
            encode_url: t.encode_url,
            accept_invalid_certs: t.accept_invalid_certs,
            saved_group_id: t.saved_group_id.clone(),
            request_vars: t.request_vars.clone(),
            tags: rustman_core::runner::parse_tag_list(&t.tags_text),
        }
    }
}

#[cfg(test)]
mod body_syntax_tests {
    use super::*;

    #[test]
    fn declared_json_always_wins() {
        assert_eq!(body_syntax_for(&BodyType::Json, ""), "json");
        assert_eq!(body_syntax_for(&BodyType::Json, "not json at all"), "json");
    }

    #[test]
    fn declared_xml_always_uses_xml_highlighting() {
        assert_eq!(body_syntax(&BodyType::Xml), "xml");
        assert_eq!(body_syntax_for(&BodyType::Xml, "<a/>"), "xml");
        assert_eq!(body_syntax_for(&BodyType::Xml, "{\"a\": 1}"), "xml");
    }

    /// The reported bug: JSON pasted into a body whose declared type is not JSON
    /// must still be highlighted as JSON.
    #[test]
    fn json_content_is_detected_regardless_of_declared_type() {
        for body_type in [BodyType::None, BodyType::Text] {
            assert_eq!(
                body_syntax_for(&body_type, r#"{"name": "value"}"#),
                "json",
                "object body should highlight as json"
            );
            assert_eq!(
                body_syntax_for(&body_type, "[1, 2, 3]"),
                "json",
                "array body should highlight as json"
            );
            assert_eq!(
                body_syntax_for(&body_type, "  \n {\"a\": 1} \n "),
                "json",
                "surrounding whitespace must not defeat detection"
            );
        }
    }

    #[test]
    fn plain_text_stays_plain() {
        assert_eq!(body_syntax_for(&BodyType::Text, "hello world"), "txt");
        assert_eq!(body_syntax_for(&BodyType::None, ""), "txt");
        assert_eq!(body_syntax_for(&BodyType::Text, "key=value&x=1"), "txt");
    }

    /// A GraphQL query is brace-delimited exactly like JSON, so the structural
    /// sniff must not claim it — the whole query would render as broken JSON.
    #[test]
    fn graphql_queries_are_not_sniffed_as_json() {
        assert_eq!(body_syntax(&BodyType::GraphQL), "txt");
        assert_eq!(body_syntax_for(&BodyType::GraphQL, "{ me { id } }"), "txt");
        assert_eq!(
            body_syntax_for(&BodyType::GraphQL, r#"{"query":"{ me }"}"#),
            "txt"
        );
    }

    /// Detection is structural, not a parse: a half-typed body is still JSON as
    /// far as highlighting is concerned, which is the common case while editing.
    #[test]
    fn incomplete_json_is_still_treated_as_json() {
        assert!(has_json_shape("{\"a\": }"));
        assert!(has_json_shape("{,,}"));
        // But an unclosed body genuinely has no closing bracket yet.
        assert!(!has_json_shape("{\"a\": 1"));
    }

    /// Replacing the body (Format, curl import, scripts) must re-language the
    /// editor, since that path keeps the existing editor for undo history.
    #[test]
    fn replacing_body_text_updates_the_editor_syntax() {
        let mut tab = RequestTabState::new();
        tab.body_type = BodyType::Text;
        tab.reset_body_editor("plain text here");
        assert_eq!(tab.body_editor.syntax(), "txt");

        let _ = tab.replace_body_text(r#"{"now": "json"}"#.to_owned());

        assert_eq!(
            tab.body_editor.syntax(),
            "json",
            "a JSON replacement should switch the editor to json"
        );
    }
}

#[cfg(test)]
mod viewer_page_tests {
    use super::*;

    fn pages_of(text: &str) -> Vec<String> {
        let starts = page_starts(text);
        starts
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                let e = starts.get(i + 1).copied().unwrap_or(text.len());
                text[s..e].to_owned()
            })
            .collect()
    }

    #[test]
    fn small_bodies_are_a_single_page() {
        assert_eq!(page_starts("{\"a\": 1}"), vec![0]);
    }

    #[test]
    fn pages_tile_contiguously_without_gaps() {
        let text = "x".repeat(VIEWER_PAGE_BYTES * 3 + 123);
        let pages = pages_of(&text);
        assert!(
            pages.len() >= 3,
            "expected several pages, got {}",
            pages.len()
        );
        assert_eq!(
            pages.concat(),
            text,
            "pages must cover the body exactly once"
        );
        assert!(pages.iter().all(|p| p.len() <= VIEWER_PAGE_BYTES));
    }

    /// Cutting at a byte offset inside a multi-byte character would panic, and
    /// `panic = "abort"` makes that fatal.
    #[test]
    fn paging_never_splits_a_character() {
        // 3 bytes each, so page boundaries land mid-character.
        let text = "€".repeat(VIEWER_PAGE_BYTES + 10);
        let pages = pages_of(&text);
        assert!(pages.len() > 1);
        assert_eq!(pages.concat(), text);
        assert!(pages.iter().all(|p| p.chars().all(|c| c == '€')));
    }

    /// A body can be modest in bytes yet have a pathological line count, which
    /// costs layout time per line regardless of total size.
    #[test]
    fn line_count_is_capped_per_page() {
        let text = "\n".repeat(VIEWER_PAGE_LINES * 3);
        assert!(
            text.len() < VIEWER_PAGE_BYTES,
            "stays under the byte budget"
        );
        let pages = pages_of(&text);
        assert!(pages.len() > 1, "line flood must still page");
        assert_eq!(pages.concat(), text, "no lines may be skipped");
        assert!(
            pages
                .iter()
                .all(|p| p.lines().count() <= VIEWER_PAGE_LINES + 1)
        );
    }

    #[test]
    fn set_viewer_content_pages_and_navigates() {
        let mut tab = RequestTabState::new();

        tab.set_viewer_content("small".to_owned(), false);
        assert_eq!(tab.response_truncated_bytes, None);
        assert_eq!(tab.viewer_page_count(), 1);
        assert_eq!(tab.response_editor.content(), "small");

        let huge = "y".repeat(VIEWER_PAGE_BYTES + 1_000);
        tab.set_viewer_content(huge.clone(), false);
        assert_eq!(tab.viewer_page_count(), 2);
        assert_eq!(tab.response_truncated_bytes, Some(huge.len()));
        // The editor must hold only the current page, not the whole body.
        assert!(tab.response_editor.content().len() <= VIEWER_PAGE_BYTES);

        tab.show_viewer_page(1);
        assert_eq!(tab.viewer_page, 1);
        assert_eq!(
            tab.response_editor.content(),
            &huge[tab.viewer_page_span().0..]
        );

        // Out-of-range pages clamp instead of panicking.
        tab.show_viewer_page(99);
        assert_eq!(tab.viewer_page, 1);
    }

    #[test]
    fn form_expand_toggles_and_pages() {
        use crate::domain::request::{FormField, FormFieldType};
        use iced_code_editor::Message as EditorMessage;

        let value = "v".repeat(VIEWER_PAGE_BYTES + 10);
        let mut tab = RequestTabState::new();
        tab.form_fields.push(FormField {
            id: "f1".to_owned(),
            key: "doc".to_owned(),
            value: value.clone(),
            field_type: FormFieldType::Text,
            enabled: true,
            file_name: None,
            file_data: None,
            mime_type: None,
        });

        assert!(!tab.form_viewers.contains_key("f1"));
        tab.toggle_form_expand("f1");
        {
            let viewer = tab.form_viewers.get("f1").expect("expanded");
            assert_eq!(viewer.page(), 0);
            assert_eq!(viewer.page_count(), 2);
            let (start, end) = viewer.page_span(&value);
            assert_eq!(viewer.editor().content(), value[start..end]);
        }

        tab.turn_form_page("f1", true);
        assert_eq!(tab.form_viewers["f1"].page(), 1);
        {
            let viewer = &tab.form_viewers["f1"];
            let (start, end) = viewer.page_span(&value);
            assert_eq!(viewer.editor().content(), value[start..end]);
        }
        tab.turn_form_page("f1", true);
        assert_eq!(tab.form_viewers["f1"].page(), 1, "clamps at last page");
        tab.turn_form_page("f1", false);
        assert_eq!(tab.form_viewers["f1"].page(), 0);

        // Typing in the page editor writes back into the field value at once.
        // (`Paste`, like the body-replacement path, needs no focus; character
        // input does, which a headless test can't provide.)
        assert!(!tab.modified);
        let _ = tab.update_form_viewer("f1", &EditorMessage::Paste("x".to_owned()));
        assert_eq!(tab.form_fields[0].value.len(), value.len() + 1);
        assert!(tab.form_fields[0].value.contains('x'));
        assert!(tab.modified, "a content edit marks the tab modified");
        let (start, end) = tab.form_viewers["f1"].page_span(&tab.form_fields[0].value);
        assert_eq!(
            tab.form_viewers["f1"].editor().content(),
            tab.form_fields[0].value[start..end]
        );

        // Navigation is not a content edit: no write-back, no modified flag.
        let clean = tab.form_fields[0].value.clone();
        tab.modified = false;
        let _ = tab.update_form_viewer("f1", &EditorMessage::SelectAll);
        assert_eq!(tab.form_fields[0].value, clean);
        assert!(!tab.modified);

        // The editor's own undo reverts the value through the same path.
        let _ = tab.update_form_viewer("f1", &EditorMessage::Undo);
        assert_eq!(tab.form_fields[0].value, value);

        // Growing a page past the budget still pages cleanly: every byte
        // stays reachable and nothing is duplicated or lost.
        let _ = tab.update_form_viewer("f1", &EditorMessage::SelectAll);
        let _ = tab.update_form_viewer(
            "f1",
            &EditorMessage::Paste("y".repeat(VIEWER_PAGE_BYTES + 100)),
        );
        let grown = tab.form_fields[0].value.clone();
        assert!(grown.len() > VIEWER_PAGE_BYTES);
        tab.turn_form_page("f1", true);
        assert!(tab.form_viewers["f1"].page_count() > 1);
        let mut covered = String::new();
        let pages = tab.form_viewers["f1"].page_count();
        for page in 0..pages {
            tab.form_viewers
                .get_mut("f1")
                .expect("open")
                .show_page(&grown, page);
            covered.push_str(&tab.form_viewers["f1"].editor().content());
        }
        assert_eq!(
            covered, grown,
            "pages must tile the edited value exactly once"
        );

        // Toggling again collapses; unknown ids are no-ops.
        tab.toggle_form_expand("f1");
        assert!(!tab.form_viewers.contains_key("f1"));
        tab.toggle_form_expand("missing");
        tab.turn_form_page("missing", true);
        let _ = tab.update_form_viewer("missing", &EditorMessage::SelectAll);
        tab.drop_form_expand("missing");
    }

    #[test]
    fn editor_edit_classifier_ignores_navigation_and_selection() {
        use iced_code_editor::{ArrowDirection, Message as EditorMessage};

        assert!(editor_message_edits_content(
            &EditorMessage::CharacterInput('x')
        ));
        assert!(editor_message_edits_content(&EditorMessage::Paste(
            "x".to_owned()
        )));
        assert!(!editor_message_edits_content(&EditorMessage::SelectAll));
        assert!(!editor_message_edits_content(&EditorMessage::Copy));
        assert!(!editor_message_edits_content(&EditorMessage::ArrowKey(
            ArrowDirection::Right,
            false
        )));
    }
}

#[cfg(test)]
mod start_tests {
    use super::*;

    #[test]
    fn a_blank_unsaved_tab_is_pristine_until_it_holds_something() {
        let mut tab = RequestTabState::new();
        assert!(tab.is_pristine());
        tab.url = "https://a.io".to_owned();
        assert!(!tab.is_pristine());
        let mut edited = RequestTabState::new();
        edited.modified = true;
        assert!(!edited.is_pristine());
        let mut saved = RequestTabState::new();
        saved.saved_as = Some(("c".to_owned(), "r".to_owned()));
        assert!(!saved.is_pristine());
    }

    #[test]
    fn the_start_card_shows_for_one_untouched_tab_and_returns_after_closing_the_last() {
        let mut tabs = TabManager::default();
        assert!(tabs.shows_start(), "first run");
        tabs.reveal_active();
        assert!(!tabs.shows_start(), "Ctrl L or a paste reveals the tab");
        tabs.close_tab(0);
        assert!(tabs.shows_start(), "closing the last tab is a fresh start");
        tabs.new_tab();
        assert_eq!(tabs.tabs.len(), 1, "the start placeholder becomes the requested tab");
        assert!(!tabs.shows_start(), "a requested new tab is revealed");
        tabs.new_tab();
        assert_eq!(tabs.tabs.len(), 2, "a second request adds another tab");
        tabs.close_tab(1);
        tabs.close_tab(0);
        assert!(tabs.shows_start(), "closing them all is a fresh start again");
    }

    #[test]
    fn undo_history_stays_within_its_byte_budget() {
        let mut tab = RequestTabState::new();
        tab.body_editor = make_code_editor(&"x".repeat(UNDO_BYTES / 4), "txt");
        for _ in 0..8 {
            tab.checkpoint(Keeps::Body);
        }
        let held: usize = tab.undo.iter().map(EditSnapshot::bytes).sum();
        assert!(held <= UNDO_BYTES, "{held} bytes held");
        assert_eq!(tab.undo.len(), UNDO_BYTES / tab.undo[0].bytes(), "as many as fit");
        for _ in 0..UNDO_ENTRIES + 10 {
            tab.checkpoint(Keeps::Fields);
        }
        assert_eq!(tab.undo.len(), UNDO_ENTRIES);
    }

    #[test]
    fn closing_a_tab_keeps_the_active_tab_active() {
        let mut tabs = TabManager::default();
        tabs.new_tab();
        tabs.new_tab();
        let ids: Vec<String> = tabs.tabs.iter().map(|t| t.id.clone()).collect();
        tabs.switch_to(1);
        tabs.close_tab(0);
        assert_eq!(tabs.active_tab().id, ids[1], "closing to the left");
        tabs.close_tab(1);
        assert_eq!(tabs.active_tab().id, ids[1], "closing to the right");
        tabs.close_tab(7);
        assert_eq!(tabs.tabs.len(), 1, "an index past the end closes nothing");
        tabs.close(&ids[0]);
        assert_eq!(tabs.tabs.len(), 1, "an id no longer open closes nothing");
    }

    #[test]
    fn opening_a_request_reveals_its_tab() {
        let mut tabs = TabManager::default();
        let req: SavedRequest = RequestTabState::new().to_request().into();
        tabs.open_request(&req);
        assert!(!tabs.shows_start());
        assert_eq!(tabs.tabs.len(), 1, "the start placeholder is replaced, not left as a second tab");
        assert_eq!(tabs.active_tab().saved_as.as_ref().map(|(_, id)| id.as_str()), Some(req.id.as_str()));
    }
}

#[cfg(test)]
mod sse_state_tests {
    use super::*;

    #[test]
    fn a_live_stream_survives_reloading_its_saved_request() {
        let mut tab = RequestTabState::new();
        let (generation, _) = tab.jobs.start(JobKind::Request);
        tab.sse.begin(generation);
        tab.sse.active = true;
        tab.is_loading = true;
        let (sender, receiver) = tokio::sync::mpsc::channel(1);
        *tab.sse.receiver_slot().lock().unwrap() = Some(receiver);

        let mut saved = SavedRequest::new_in("c".into(), "r".into());
        saved.url = "https://x.io/events".into();
        tab.reload_saved(&saved);

        assert!(tab.sse.active);
        assert_eq!(tab.sse.generation, generation);
        assert!(tab.is_loading);
        assert_eq!(tab.url, "https://x.io/events");
        assert!(
            tab.sse.receiver_slot().lock().unwrap().take().is_some(),
            "the parked event receiver stays for the subscription"
        );
        drop(sender);
    }

    #[test]
    fn appending_events_updates_the_body_and_follows_the_tail_page() {
        let mut tab = RequestTabState::new();
        tab.start_sse_response(
            HttpResponse {
                status: 200,
                status_text: "OK".into(),
                ..Default::default()
            },
            30_000,
        );
        tab.append_sse_text("data: one\n\n");
        let response = tab.response.as_ref().unwrap();
        assert_eq!(response.body, "data: one\n\n");
        assert_eq!(response.body_size, response.body.len());
        assert_eq!(tab.viewer_full, response.body);
        assert_eq!(tab.response_editor.content(), response.body);
        assert_eq!(tab.response_view.as_ref().unwrap().size.as_deref(), Some("11 B"));
        assert_eq!(tab.response_truncated_bytes, None);

        let long = "x".repeat(VIEWER_PAGE_BYTES + 10);
        tab.append_sse_text(&long);
        assert!(tab.viewer_page_count() > 1);
        assert_eq!(tab.viewer_page, tab.viewer_page_count() - 1, "follows the tail");
        assert_eq!(tab.response_truncated_bytes, Some(tab.viewer_full.len()));
        assert!(tab.response_editor.content().len() <= VIEWER_PAGE_BYTES);
        assert_eq!(
            tab.response.as_ref().unwrap().body_size,
            tab.response.as_ref().unwrap().body.len()
        );

        tab.show_viewer_page(0);
        let first_page = tab.response_editor.content();
        tab.append_sse_text("data: late\n\n");
        assert_eq!(tab.viewer_page, 0, "an earlier page stays put");
        assert_eq!(tab.response_editor.content(), first_page);
        assert_eq!(tab.response_truncated_bytes, Some(tab.viewer_full.len()));
        assert_eq!(
            tab.response.as_ref().unwrap().body_size,
            tab.response.as_ref().unwrap().body.len()
        );
    }
}

#[cfg(test)]
mod session_round_trip_tests {
    use super::*;

    fn restore(raw_body: &str) -> String {
        let mut tab = RequestTabState::new();
        tab.body_editor = make_code_editor(raw_body, "json");
        let snap: TabSnapshot = (&tab).into();
        let encoded = serde_json::to_string(&snap).unwrap();
        let decoded: TabSnapshot = serde_json::from_str(&encoded).unwrap();
        let restored = make_code_editor(&decoded.body, "json");
        restored.content()
    }

    #[test]
    fn pretty_json_survives_session_round_trip() {
        let raw = "{\n  \"name\": \"anime\",\n  \"tags\": [\"a\", \"b\"],\n  \"n\": 42\n}";
        assert_eq!(restore(raw), raw);
    }

    #[test]
    fn minified_json_survives_session_round_trip() {
        let raw = "{\"name\":\"anime\",\"tags\":[\"a\",\"b\"],\"n\":42}";
        assert_eq!(restore(raw), raw);
    }

    #[test]
    fn json_with_escapes_survives_session_round_trip() {
        let raw = "{\n  \"body\": \"line1\\nline2\",\n  \"q\": \"say \\\"hi\\\"\"\n}";
        assert_eq!(restore(raw), raw);
    }

    #[test]
    fn oauth2_and_aws_fields_survive_the_session_round_trip() {
        let mut tab = RequestTabState::new();
        tab.auth_type = AuthType::OAuth2;
        tab.oauth2_grant = OAuth2Grant::Password;
        tab.oauth2_authorization_url = "https://auth.test/authorize".into();
        tab.oauth2_access_token_url = "https://auth.test/token".into();
        tab.oauth2_refresh_token_url = "https://auth.test/refresh".into();
        tab.oauth2_client_id = "client-id".into();
        tab.oauth2_client_secret = "client-secret".into();
        tab.oauth2_scope = "read write".into();
        tab.oauth2_username = "alice".into();
        tab.oauth2_password = "password".into();
        tab.oauth2_redirect_uri = "https://app.test/cb".into();
        tab.oauth2_token_id = "storefront".into();
        tab.oauth2_token_placement = TokenPlacement::Url;
        tab.oauth2_token_prefix = "Token".into();
        tab.oauth2_token_param = "token".into();
        tab.oauth2_auto_fetch = true;
        tab.oauth2_auto_refresh = true;
        tab.oauth2_access_token = "access-token".into();
        tab.oauth2_refresh_token = "refresh-token".into();
        tab.oauth2_expires_at = 42;
        tab.oauth2_extra_params = vec![
            KeyValue {
                id: "row-on".into(),
                key: "audience".into(),
                value: "storefront".into(),
                enabled: true,
            },
            KeyValue {
                id: "row-off".into(),
                key: "resource".into(),
                value: "ignored".into(),
                enabled: false,
            },
        ];
        tab.aws_access_key_id = "AKIAEXAMPLE".into();
        tab.aws_secret_access_key = "aws-secret".into();
        tab.aws_session_token = "aws-session".into();
        tab.aws_region = "us-east-1".into();
        tab.aws_service = "execute-api".into();
        tab.aws_profile_name = "dev".into();

        let snap: TabSnapshot = (&tab).into();
        let encoded = serde_json::to_string(&snap).unwrap();
        let decoded: TabSnapshot = serde_json::from_str(&encoded).unwrap();
        let restored = RequestTabState::from_snapshot(decoded);
        assert_eq!(restored.auth_type, AuthType::OAuth2);
        assert_eq!(restored.oauth2_grant, OAuth2Grant::Password);
        assert_eq!(restored.oauth2_authorization_url, "https://auth.test/authorize");
        assert_eq!(restored.oauth2_access_token_url, "https://auth.test/token");
        assert_eq!(restored.oauth2_refresh_token_url, "https://auth.test/refresh");
        assert_eq!(restored.oauth2_client_id, "client-id");
        assert_eq!(restored.oauth2_client_secret, "client-secret");
        assert_eq!(restored.oauth2_scope, "read write");
        assert_eq!(restored.oauth2_username, "alice");
        assert_eq!(restored.oauth2_password, "password");
        assert_eq!(restored.oauth2_redirect_uri, "https://app.test/cb");
        assert_eq!(restored.oauth2_token_id, "storefront");
        assert_eq!(restored.oauth2_token_placement, TokenPlacement::Url);
        assert_eq!(restored.oauth2_token_prefix, "Token");
        assert_eq!(restored.oauth2_token_param, "token");
        assert!(restored.oauth2_auto_fetch && restored.oauth2_auto_refresh);
        assert_eq!(restored.oauth2_access_token, "access-token");
        assert_eq!(restored.oauth2_refresh_token, "refresh-token");
        assert_eq!(restored.oauth2_expires_at, 42);
        assert_eq!(restored.oauth2_extra_params.len(), 2);
        assert!(!restored.oauth2_extra_params[1].enabled, "disabled rows survive");
        assert_eq!(restored.aws_access_key_id, "AKIAEXAMPLE");
        assert_eq!(restored.aws_secret_access_key, "aws-secret");
        assert_eq!(restored.aws_session_token, "aws-session");
        assert_eq!(restored.aws_region, "us-east-1");
        assert_eq!(restored.aws_service, "execute-api");
        assert_eq!(restored.aws_profile_name, "dev");

        let saved: SavedRequest = restored.to_request().into();
        assert_eq!(saved.oauth2_extra_params.len(), 2);
        let model = restored.to_request();
        assert_eq!(model.auth.oauth2.extra_params.len(), 2);
    }

    #[test]
    fn crlf_body_survives_session_round_trip() {
        let raw = "{\r\n  \"a\": 1\r\n}";
        assert_eq!(restore(raw), raw);
    }
}
