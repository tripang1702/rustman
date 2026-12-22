//! Transient state of an open collection settings page: the active tab,
//! the editable draft of its settings, and the script editors.

use iced::widget::text_editor;

use crate::domain::collection::{Collection, CollectionSettings};
use crate::domain::environment::EnvVariable;

/// The collection page's top-level tabs, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CollectionTab {
    #[default]
    Overview,
    Headers,
    Vars,
    Auth,
    Script,
    Tests,
    Protobuf,
    Settings,
}

impl CollectionTab {
    pub const ALL: [CollectionTab; 8] = [
        CollectionTab::Overview,
        CollectionTab::Headers,
        CollectionTab::Vars,
        CollectionTab::Auth,
        CollectionTab::Script,
        CollectionTab::Tests,
        CollectionTab::Protobuf,
        CollectionTab::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CollectionTab::Overview => "Overview",
            CollectionTab::Headers => "Headers",
            CollectionTab::Vars => "Vars",
            CollectionTab::Auth => "Auth",
            CollectionTab::Script => "Script",
            CollectionTab::Tests => "Tests",
            CollectionTab::Protobuf => "Protobuf",
            CollectionTab::Settings => "Settings",
        }
    }
}

/// The Settings tab's subpages, matching Bruno's General and Protocol groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CollectionSettingsTab {
    #[default]
    Presets,
    Proxy,
    ClientCertificates,
    Tls,
    Http,
    Graphql,
}

/// Which variable table on the Vars tab an edit targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionVarsPart {
    /// Collection variables (`Collection.variables`), used before the request.
    PreRequest,
    /// Post-response variables stored in the settings draft.
    PostResponse,
}

pub struct CollectionPageState {
    pub collection_id: String,
    pub tab: CollectionTab,
    pub settings_tab: CollectionSettingsTab,
    pub draft: CollectionSettings,
    pub variables: Vec<EnvVariable>,
    /// Runner tags as typed, comma-separated; saved with the collection.
    pub tags_text: String,
    pub pre_request_editor: text_editor::Content,
    pub post_response_editor: text_editor::Content,
    pub tests_editor: text_editor::Content,
    pub headers_bulk: Option<text_editor::Content>,
    pub dirty: bool,
}

impl CollectionPageState {
    /// Opens a collection page on a copy of `collection`'s settings, so
    /// edits stay a draft until Save.
    pub fn load(collection: &Collection) -> Self {
        let mut draft = collection.settings_or_default();
        if draft.auth.auth_type == crate::domain::request::AuthType::Inherit {
            draft.auth.auth_type = crate::domain::request::AuthType::None;
        }
        draft.response_vars = with_ids(draft.response_vars.clone());
        let pre_request_editor = text_editor::Content::with_text(&draft.scripts.pre_request);
        let post_response_editor = text_editor::Content::with_text(&draft.scripts.post_response);
        let tests_editor = text_editor::Content::with_text(&draft.tests);
        Self {
            collection_id: collection.id.clone(),
            tab: CollectionTab::default(),
            settings_tab: CollectionSettingsTab::default(),
            draft,
            variables: with_ids(collection.variables.clone()),
            tags_text: collection.tags.join(", "),
            pre_request_editor,
            post_response_editor,
            tests_editor,
            headers_bulk: None,
            dirty: false,
        }
    }

    /// Rebuilds the script strings in the draft from the three editors (the
    /// editors are the live content; the strings are synced on edit too).
    pub fn sync_scripts_from_editors(&mut self) {
        self.draft.scripts.pre_request = self.pre_request_editor.text();
        self.draft.scripts.post_response = self.post_response_editor.text();
        self.draft.tests = self.tests_editor.text();
    }

    pub fn active_headers(&self) -> usize {
        self.draft
            .headers
            .iter()
            .filter(|h| h.enabled && !h.key.trim().is_empty())
            .count()
    }

    pub fn active_vars(&self) -> usize {
        let pre = self
            .variables
            .iter()
            .filter(|v| v.enabled && !v.key.trim().is_empty())
            .count();
        let post = self
            .draft
            .response_vars
            .iter()
            .filter(|v| v.enabled && !v.key.trim().is_empty())
            .count();
        pre + post
    }

    pub fn has_scripts(&self) -> bool {
        !self.draft.scripts.pre_request.trim().is_empty()
            || !self.draft.scripts.post_response.trim().is_empty()
            || self.draft.script_flow != crate::domain::collection::ScriptFlow::default()
    }

    pub fn has_tests(&self) -> bool {
        !self.draft.tests.trim().is_empty()
    }

    pub fn has_protobuf(&self) -> bool {
        !self.draft.protobuf.proto_files.is_empty()
            || !self.draft.protobuf.import_paths.is_empty()
    }

    pub fn has_settings(&self) -> bool {
        self.draft.presets != Default::default()
            || !self.draft.env_file.trim().is_empty()
            || self.draft.proxy != Default::default()
            || !self.draft.client_certificates.is_empty()
            || self.draft.accept_invalid_certs.is_some()
            || self.draft.request_settings.is_configured()
    }
}

/// Gives every variable row without an id a fresh one, so table actions can
/// address it.
pub fn with_ids(rows: Vec<EnvVariable>) -> Vec<EnvVariable> {
    rows.into_iter()
        .map(|mut row| {
            if row.id.is_empty() {
                row.id = uuid::Uuid::new_v4().to_string();
            }
            row
        })
        .collect()
}
