//! The dedicated collection settings page: draft edits live in
//! `AppState::collection_page` until Save writes both the collection's
//! variables and its settings in one transaction.

use iced::Task;
use rustman_core::store::Change;

use crate::app::AppState;
use crate::domain::collection::{ClientCertificate, ProtobufImportPath};
use crate::domain::environment::EnvVariable;
use crate::domain::request::{ApiKeyLocation, AuthType, KeyValue, OAuth2Grant, TokenPlacement};
use crate::message::{
    CollectionMsg, KvField, Message, OAuth2ExtraParamAction, OAuth2TokenTarget,
};
use crate::state::collection_page::{CollectionPageState, CollectionTab, CollectionVarsPart};

/// Opens the collection page on `id`, optionally jumping to a tab. Clicking
/// the collection already open keeps its draft rather than discarding it.
pub(in crate::app) fn open_collection(
    state: &mut AppState,
    id: &str,
    tab: Option<CollectionTab>,
) -> bool {
    let Some(collection) = state.collections.iter().find(|c| c.id == id).cloned() else {
        return false;
    };
    state.example_view = None;
    let already_open = state
        .collection_page
        .as_ref()
        .is_some_and(|page| page.collection_id == id);
    if !already_open {
        state.collection_page = Some(CollectionPageState::load(&collection));
    }
    if let (Some(page), Some(tab)) = (state.collection_page.as_mut(), tab) {
        page.tab = tab;
    }
    true
}

pub(super) fn handle(state: &mut AppState, msg: CollectionMsg) -> Task<Message> {
    match msg {
        CollectionMsg::TabSelected(tab) => {
            if let Some(page) = state.collection_page.as_mut() {
                page.tab = tab;
            }
        }
        CollectionMsg::SettingsTabSelected(tab) => {
            if let Some(page) = state.collection_page.as_mut() {
                page.settings_tab = tab;
            }
        }
        CollectionMsg::TagsChanged(value) => {
            if let Some(page) = state.collection_page.as_mut() {
                page.tags_text = value;
                page.dirty = true;
            }
        }
        CollectionMsg::Saved => return save(state),
        CollectionMsg::Closed => {
            state.collection_page = None;
        }
        CollectionMsg::HeaderAppended(field, text) => {
            let Some(page) = state.collection_page.as_mut() else {
                return Task::none();
            };
            page.draft.headers.push(KeyValue::new_empty());
            let row = page.draft.headers.last_mut().expect("just pushed");
            match field {
                KvField::Key => row.key = text,
                KvField::Value => row.value = text,
            }
            let id = row.id.clone();
            page.dirty = true;
            return focus_cell(&id, field);
        }
        CollectionMsg::HeaderToggled(id) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(row) = page.draft.headers.iter_mut().find(|h| h.id == id) {
                    row.enabled = !row.enabled;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::HeaderKeyChanged(id, key) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(row) = page.draft.headers.iter_mut().find(|h| h.id == id) {
                    row.key = key;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::HeaderValueChanged(id, value) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(row) = page.draft.headers.iter_mut().find(|h| h.id == id) {
                    row.value = value;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::HeaderRemoved(id) => {
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.headers.retain(|h| h.id != id);
                page.dirty = true;
            }
        }
        CollectionMsg::HeadersBulkToggle => {
            if let Some(page) = state.collection_page.as_mut() {
                if page.headers_bulk.take().is_none() {
                    let text = super::request::serialize_bulk_kv(&page.draft.headers, false);
                    page.headers_bulk = Some(iced::widget::text_editor::Content::with_text(&text));
                }
            }
        }
        CollectionMsg::HeadersBulkEdited(action) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(content) = page.headers_bulk.as_mut() {
                    let edits = action.is_edit();
                    content.perform(action);
                    if edits {
                        page.draft.headers = super::request::parse_bulk_kv(&content.text(), false);
                        page.dirty = true;
                    }
                }
            }
        }
        CollectionMsg::VarAdded(part) => {
            if let Some(page) = state.collection_page.as_mut() {
                var_rows_mut(page, part).push(EnvVariable::new(String::new(), String::new()));
                page.dirty = true;
            }
        }
        CollectionMsg::VarRemoved(part, id) => {
            if let Some(page) = state.collection_page.as_mut() {
                var_rows_mut(page, part).retain(|v| v.id != id);
                page.dirty = true;
            }
        }
        CollectionMsg::VarToggled(part, id) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(row) = var_rows_mut(page, part).iter_mut().find(|v| v.id == id) {
                    row.enabled = !row.enabled;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::VarKeyChanged(part, id, key) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(row) = var_rows_mut(page, part).iter_mut().find(|v| v.id == id) {
                    row.key = key;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::VarValueChanged(part, id, value) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(row) = var_rows_mut(page, part).iter_mut().find(|v| v.id == id) {
                    row.value = value;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::VarKindChanged(part, id, kind) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(row) = var_rows_mut(page, part).iter_mut().find(|v| v.id == id) {
                    row.kind = kind;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::VarSecretToggled(part, id) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(row) = var_rows_mut(page, part).iter_mut().find(|v| v.id == id) {
                    row.secret = !row.secret;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::VarDescriptionChanged(part, id, description) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(row) = var_rows_mut(page, part).iter_mut().find(|v| v.id == id) {
                    row.description = description;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::AuthTypeChanged(id) => {
            let auth_type: AuthType = id.parse().unwrap_or(AuthType::None);
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.auth.auth_type = auth_type;
                page.dirty = true;
            }
        }
        CollectionMsg::BearerTokenChanged(v) => edit_auth(state, |a| a.bearer_token = v),
        CollectionMsg::BasicUserChanged(v) => edit_auth(state, |a| a.basic_user = v),
        CollectionMsg::BasicPassChanged(v) => edit_auth(state, |a| a.basic_pass = v),
        CollectionMsg::ApiKeyNameChanged(v) => edit_auth(state, |a| a.api_key_name = v),
        CollectionMsg::ApiKeyValueChanged(v) => edit_auth(state, |a| a.api_key_value = v),
        CollectionMsg::ApiKeyLocationChanged(v) => {
            let location = v.parse::<ApiKeyLocation>().unwrap_or(ApiKeyLocation::Header);
            edit_auth(state, move |a| a.api_key_location = location);
        }
        CollectionMsg::CookieStringChanged(v) => edit_auth(state, |a| a.cookie_string = v),
        CollectionMsg::JwtSecretChanged(v) => edit_auth(state, |a| a.jwt_secret = v),
        CollectionMsg::JwtSubjectChanged(v) => edit_auth(state, |a| a.jwt_subject = v),
        CollectionMsg::WsseUsernameChanged(v) => edit_auth(state, |a| a.wsse_username = v),
        CollectionMsg::WssePasswordChanged(v) => edit_auth(state, |a| a.wsse_password = v),
        CollectionMsg::DigestUsernameChanged(v) => edit_auth(state, |a| a.digest_username = v),
        CollectionMsg::DigestPasswordChanged(v) => edit_auth(state, |a| a.digest_password = v),
        CollectionMsg::NtlmUsernameChanged(v) => edit_auth(state, |a| a.ntlm_username = v),
        CollectionMsg::NtlmPasswordChanged(v) => edit_auth(state, |a| a.ntlm_password = v),
        CollectionMsg::NtlmDomainChanged(v) => edit_auth(state, |a| a.ntlm_domain = v),
        CollectionMsg::OAuth2GrantChanged(v) => {
            let grant: OAuth2Grant = v.parse().unwrap_or_default();
            edit_auth(state, move |a| a.oauth2_grant = grant);
        }
        CollectionMsg::OAuth2FieldChanged(field, v) => {
            edit_auth(state, move |a| crate::app::oauth2::apply_oauth2_field(a, field, v));
        }
        CollectionMsg::OAuth2PlacementChanged(v) => {
            let placement: TokenPlacement = v.parse().unwrap_or_default();
            edit_auth(state, move |a| a.oauth2_token_placement = placement);
        }
        CollectionMsg::OAuth2AutoFetchToggled => {
            edit_auth(state, |a| a.oauth2_auto_fetch = !a.oauth2_auto_fetch);
        }
        CollectionMsg::OAuth2AutoRefreshToggled => {
            edit_auth(state, |a| a.oauth2_auto_refresh = !a.oauth2_auto_refresh);
        }
        CollectionMsg::OAuth2ExtraParams(action) => {
            use OAuth2ExtraParamAction as A;
            let Some(page) = state.collection_page.as_mut() else {
                return Task::none();
            };
            match action {
                A::Appended(field, text) => {
                    page.draft.auth.oauth2_extra_params.push(KeyValue::new_empty());
                    let row = page
                        .draft
                        .auth
                        .oauth2_extra_params
                        .last_mut()
                        .expect("just pushed");
                    match field {
                        KvField::Key => row.key = text,
                        KvField::Value => row.value = text,
                    }
                    let id = row.id.clone();
                    page.dirty = true;
                    return crate::app::oauth2::focus_row(&id, field);
                }
                A::Toggled(id) => {
                    if let Some(row) = page
                        .draft
                        .auth
                        .oauth2_extra_params
                        .iter_mut()
                        .find(|r| r.id == id)
                    {
                        row.enabled = !row.enabled;
                        page.dirty = true;
                    }
                }
                A::KeyChanged(id, v) => {
                    if let Some(row) = page
                        .draft
                        .auth
                        .oauth2_extra_params
                        .iter_mut()
                        .find(|r| r.id == id)
                    {
                        row.key = v;
                        page.dirty = true;
                    }
                }
                A::ValueChanged(id, v) => {
                    if let Some(row) = page
                        .draft
                        .auth
                        .oauth2_extra_params
                        .iter_mut()
                        .find(|r| r.id == id)
                    {
                        row.value = v;
                        page.dirty = true;
                    }
                }
                A::Removed(id) => {
                    let before = page.draft.auth.oauth2_extra_params.len();
                    page.draft.auth.oauth2_extra_params.retain(|r| r.id != id);
                    if page.draft.auth.oauth2_extra_params.len() != before {
                        page.dirty = true;
                    }
                }
            }
        }
        CollectionMsg::OAuth2FetchToken => {
            let Some((id, auth)) = state
                .collection_page
                .as_ref()
                .map(|p| (p.collection_id.clone(), p.draft.auth.clone()))
            else {
                return Task::none();
            };
            let Some(resolved) =
                crate::app::oauth2::resolved_collection_oauth2(state, &id, None, &auth)
            else {
                state.status_message =
                    Some("Choose OAuth 2.0 auth and fill in its fields first.".to_owned());
                return Task::none();
            };
            return crate::app::oauth2::fetch_task(
                state,
                resolved,
                OAuth2TokenTarget::Collection(id),
            );
        }
        CollectionMsg::OAuth2ClearCache => {
            let Some((id, auth)) = state
                .collection_page
                .as_ref()
                .map(|p| (p.collection_id.clone(), p.draft.auth.clone()))
            else {
                return Task::none();
            };
            crate::app::oauth2::forget_collection_token(state, &id, None, &auth);
            edit_auth(state, crate::app::oauth2::clear_oauth2_token);
            state.status_message = Some("OAuth 2.0 token cache cleared".to_owned());
        }
        CollectionMsg::AwsV4FieldChanged(field, v) => {
            edit_auth(state, move |a| crate::app::oauth2::apply_aws_v4_field(a, field, v));
        }
        CollectionMsg::PreRequestEdited(action) => {
            edit_script(state, ScriptSlot::PreRequest, action);
        }
        CollectionMsg::PostResponseEdited(action) => {
            edit_script(state, ScriptSlot::PostResponse, action);
        }
        CollectionMsg::TestsEdited(action) => edit_script(state, ScriptSlot::Tests, action),
        CollectionMsg::ScriptFlowChanged(flow) => {
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.script_flow = flow;
                page.dirty = true;
            }
        }
        CollectionMsg::ProtoFileAdded => {
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.protobuf.proto_files.push(String::new());
                page.dirty = true;
            }
        }
        CollectionMsg::ProtoFileChanged(index, path) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(slot) = page.draft.protobuf.proto_files.get_mut(index) {
                    *slot = path;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::ProtoFileRemoved(index) => {
            if let Some(page) = state.collection_page.as_mut() {
                if index < page.draft.protobuf.proto_files.len() {
                    page.draft.protobuf.proto_files.remove(index);
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::ImportPathAdded => {
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.protobuf.import_paths.push(ProtobufImportPath {
                    path: String::new(),
                    enabled: true,
                });
                page.dirty = true;
            }
        }
        CollectionMsg::ImportPathChanged(index, path) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(slot) = page.draft.protobuf.import_paths.get_mut(index) {
                    slot.path = path;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::ImportPathToggled(index) => {
            if let Some(page) = state.collection_page.as_mut() {
                if let Some(slot) = page.draft.protobuf.import_paths.get_mut(index) {
                    slot.enabled = !slot.enabled;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::ImportPathRemoved(index) => {
            if let Some(page) = state.collection_page.as_mut() {
                if index < page.draft.protobuf.import_paths.len() {
                    page.draft.protobuf.import_paths.remove(index);
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::PresetRequestTypeChanged(kind) => {
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.presets.request_type = kind;
                page.dirty = true;
            }
        }
        CollectionMsg::PresetRequestUrlChanged(url) => {
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.presets.request_url = url;
                page.dirty = true;
            }
        }
        CollectionMsg::PresetEnvironmentChanged(env) => {
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.presets.default_environment = env;
                page.dirty = true;
            }
        }
        CollectionMsg::EnvFileChanged(path) => {
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.env_file = path;
                page.dirty = true;
            }
        }
        CollectionMsg::ProxyModeChanged(mode) => {
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.proxy.mode = mode;
                page.dirty = true;
            }
        }
        CollectionMsg::ProxyProtocolChanged(v) => edit_proxy(state, |p| p.protocol = v),
        CollectionMsg::ProxyHostnameChanged(v) => edit_proxy(state, |p| p.hostname = v),
        CollectionMsg::ProxyPortChanged(v) => edit_proxy(state, |p| p.port = v),
        CollectionMsg::ProxyAuthToggled => edit_proxy(state, |p| p.auth_enabled = !p.auth_enabled),
        CollectionMsg::ProxyUsernameChanged(v) => edit_proxy(state, |p| p.username = v),
        CollectionMsg::ProxyPasswordChanged(v) => edit_proxy(state, |p| p.password = v),
        CollectionMsg::ProxyBypassChanged(v) => edit_proxy(state, |p| p.bypass_proxy = v),
        CollectionMsg::CertAdded => {
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.client_certificates.push(ClientCertificate::default());
                page.dirty = true;
            }
        }
        CollectionMsg::CertRemoved(index) => {
            if let Some(page) = state.collection_page.as_mut() {
                if index < page.draft.client_certificates.len() {
                    page.draft.client_certificates.remove(index);
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::CertDomainChanged(index, v) => edit_cert(state, index, |c| c.domain = v),
        CollectionMsg::CertTypeChanged(index, kind) => edit_cert(state, index, |c| c.cert_type = kind),
        CollectionMsg::CertFilePathChanged(index, v) => edit_cert(state, index, |c| c.cert_file_path = v),
        CollectionMsg::CertKeyFilePathChanged(index, v) => {
            edit_cert(state, index, |c| c.key_file_path = v);
        }
        CollectionMsg::CertPfxFilePathChanged(index, v) => {
            edit_cert(state, index, |c| c.pfx_file_path = v);
        }
        CollectionMsg::CertPassphraseChanged(index, v) => edit_cert(state, index, |c| c.passphrase = v),
        CollectionMsg::CertDisabledToggled(index) => {
            edit_cert(state, index, |c| c.disabled = !c.disabled);
        }
        CollectionMsg::HttpVersionChanged(mode) => {
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.request_settings.http_version = mode;
                page.dirty = true;
            }
        }
        CollectionMsg::GraphqlVersionChanged(mode) => {
            if let Some(page) = state.collection_page.as_mut() {
                page.draft.request_settings.graphql_version = mode;
                page.dirty = true;
            }
        }
        CollectionMsg::AcceptInvalidCertsToggled => {
            let inherited = state.tls_options.accept_invalid_certs;
            if let Some(page) = state.collection_page.as_mut() {
                let effective = page.draft.accept_invalid_certs.unwrap_or(inherited);
                let next = Some(!effective);
                if page.draft.accept_invalid_certs != next {
                    page.draft.accept_invalid_certs = next;
                    page.dirty = true;
                }
            }
        }
        CollectionMsg::AcceptInvalidCertsReset => {
            if let Some(page) = state.collection_page.as_mut()
                && page.draft.accept_invalid_certs.take().is_some()
            {
                page.dirty = true;
            }
        }
    }
    Task::none()
}

fn var_rows_mut(page: &mut CollectionPageState, part: CollectionVarsPart) -> &mut Vec<EnvVariable> {
    match part {
        CollectionVarsPart::PreRequest => &mut page.variables,
        CollectionVarsPart::PostResponse => &mut page.draft.response_vars,
    }
}

fn edit_auth(state: &mut AppState, apply: impl FnOnce(&mut crate::domain::collection::CollectionAuth)) {
    if let Some(page) = state.collection_page.as_mut() {
        apply(&mut page.draft.auth);
        page.dirty = true;
    }
}

fn edit_proxy(state: &mut AppState, apply: impl FnOnce(&mut crate::domain::collection::CollectionProxy)) {
    if let Some(page) = state.collection_page.as_mut() {
        apply(&mut page.draft.proxy);
        page.dirty = true;
    }
}

fn edit_cert(state: &mut AppState, index: usize, apply: impl FnOnce(&mut ClientCertificate)) {
    if let Some(page) = state.collection_page.as_mut() {
        if let Some(cert) = page.draft.client_certificates.get_mut(index) {
            apply(cert);
            page.dirty = true;
        }
    }
}

enum ScriptSlot {
    PreRequest,
    PostResponse,
    Tests,
}

fn edit_script(state: &mut AppState, slot: ScriptSlot, action: iced::widget::text_editor::Action) {
    let Some(page) = state.collection_page.as_mut() else {
        return;
    };
    let edited = action.is_edit();
    match slot {
        ScriptSlot::PreRequest => page.pre_request_editor.perform(action),
        ScriptSlot::PostResponse => page.post_response_editor.perform(action),
        ScriptSlot::Tests => page.tests_editor.perform(action),
    }
    if edited {
        page.sync_scripts_from_editors();
        page.dirty = true;
    }
}

fn focus_cell(row_id: &str, field: KvField) -> Task<Message> {
    let id = crate::ui::components::kv_table::input_id(row_id, field);
    iced::widget::operation::focus(id.clone()).chain(iced::widget::operation::move_cursor_to_end(id))
}

fn clean_headers(rows: Vec<KeyValue>) -> Vec<KeyValue> {
    rows.into_iter()
        .filter(|h| !h.key.trim().is_empty())
        .map(|mut row| {
            row.key = row.key.trim().to_owned();
            row
        })
        .collect()
}

fn clean_vars(rows: Vec<EnvVariable>) -> Vec<EnvVariable> {
    rows.into_iter()
        .filter(|v| !v.key.trim().is_empty())
        .map(|mut row| {
            row.key = row.key.trim().to_owned();
            if row.id.is_empty() {
                row.id = uuid::Uuid::new_v4().to_string();
            }
            row
        })
        .collect()
}

fn save(state: &mut AppState) -> Task<Message> {
    let Some(page) = state.collection_page.as_mut() else {
        return Task::none();
    };
    if !page.dirty {
        return Task::none();
    }
    page.sync_scripts_from_editors();
    let mut settings = page.draft.clone();
    settings.headers = clean_headers(settings.headers);
    settings.response_vars = clean_vars(settings.response_vars);
    settings.protobuf.proto_files.retain(|p| !p.trim().is_empty());
    settings.protobuf.import_paths.retain(|p| !p.path.trim().is_empty());
    settings.env_file = settings.env_file.trim().to_owned();
    let variables = clean_vars(std::mem::take(&mut page.variables));
    page.variables = variables.clone();
    let tags = rustman_core::runner::parse_tag_list(&page.tags_text);
    page.tags_text = tags.join(", ");
    page.draft = settings.clone();
    page.dirty = false;
    let id = page.collection_id.clone();
    let stored = (!settings.is_empty()).then(|| Box::new(settings.clone()));
    let previous_accept_invalid_certs = state
        .collections
        .iter()
        .find(|c| c.id == id)
        .and_then(|c| c.settings_or_default().accept_invalid_certs);
    let Some(collection) = state.collections.iter_mut().find(|c| c.id == id) else {
        state.collection_page = None;
        return Task::none();
    };
    collection.variables = variables.clone();
    collection.tags = tags.clone();
    collection.settings = stored.clone();
    let mut changes = vec![
        Change::SetCollectionVariables {
            id: id.clone(),
            variables,
        },
        Change::SetCollectionSettings {
            id: id.clone(),
            settings: stored,
        },
        Change::SetCollectionTags {
            id: id.clone(),
            tags,
        },
    ];
    // A changed collection certificate policy propagates to every request in
    // the collection (including overrides), saved ones and open tabs alike.
    let accept_invalid_certs = settings.accept_invalid_certs;
    if previous_accept_invalid_certs != accept_invalid_certs {
        if let Some(requests) = state.requests.get_mut(&id) {
            for request in requests.iter_mut() {
                if request.accept_invalid_certs != accept_invalid_certs {
                    request.accept_invalid_certs = accept_invalid_certs;
                    changes.push(Change::PutRequest(Box::new(request.clone())));
                }
            }
        }
        for tab in &mut state.tabs.tabs {
            if tab.collection_id() != Some(id.as_str()) {
                continue;
            }
            tab.accept_invalid_certs = accept_invalid_certs;
            if let Some((collection_id, request_id)) = tab.saved_as.clone() {
                let saved = state
                    .requests
                    .get(&collection_id)
                    .and_then(|requests| requests.iter().find(|r| r.id == request_id));
                tab.modified = !saved.is_some_and(|saved| tab.matches_saved(Some(saved)));
            }
        }
    }
    state.write(changes);
    state.status_message = Some("Collection saved".to_owned());
    Task::none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{CollectionMsg, Message as UiMessage};
    use crate::state::collection_page::CollectionSettingsTab;
    use rustman_core::domain::collection::ClientCertificateType;
    use rustman_core::domain::request::AuthType;

    fn send(state: &mut AppState, msg: CollectionMsg) {
        let _ = crate::app::update::update(state, UiMessage::Collection(msg));
    }

    fn push_collection(state: &mut AppState, name: &str) -> String {
        let collection = crate::domain::collection::Collection::new(name.into());
        let id = collection.id.clone();
        state.write(vec![Change::PutCollection(collection.clone())]);
        state.collections.push(collection);
        id
    }

    #[test]
    fn collection_page_keeps_an_unsaved_draft_and_persists_every_settings_surface() {
        let dir = crate::test_support::TempDir::new("collection-page-save");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let id = push_collection(&mut state, "API");
        assert!(open_collection(&mut state, &id, Some(CollectionTab::Vars)));
        assert_eq!(state.collection_page.as_ref().unwrap().tab, CollectionTab::Vars);
        assert_eq!(state.collection_page.as_ref().unwrap().settings_tab, CollectionSettingsTab::Presets);

        // Headers, including one disabled row.
        send(&mut state, CollectionMsg::HeaderAppended(crate::message::KvField::Key, " X-Test ".into()));
        let header_id = state.collection_page.as_ref().unwrap().draft.headers[0].id.clone();
        send(&mut state, CollectionMsg::HeaderValueChanged(header_id, "1".into()));
        send(&mut state, CollectionMsg::HeaderAppended(crate::message::KvField::Key, "X-Off".into()));
        let off_id = state.collection_page.as_ref().unwrap().draft.headers[1].id.clone();
        send(&mut state, CollectionMsg::HeaderToggled(off_id));

        // Pre-request and post-response variables.
        send(&mut state, CollectionMsg::VarAdded(CollectionVarsPart::PreRequest));
        let pre_id = state.collection_page.as_ref().unwrap().variables[0].id.clone();
        send(&mut state, CollectionMsg::VarKeyChanged(CollectionVarsPart::PreRequest, pre_id.clone(), "base".into()));
        send(&mut state, CollectionMsg::VarValueChanged(CollectionVarsPart::PreRequest, pre_id, "https://api.test".into()));
        send(&mut state, CollectionMsg::VarAdded(CollectionVarsPart::PostResponse));
        let post_id = state.collection_page.as_ref().unwrap().draft.response_vars[0].id.clone();
        send(&mut state, CollectionMsg::VarKeyChanged(CollectionVarsPart::PostResponse, post_id.clone(), "last".into()));
        send(&mut state, CollectionMsg::VarValueChanged(CollectionVarsPart::PostResponse, post_id.clone(), "id".into()));
        send(&mut state, CollectionMsg::VarSecretToggled(CollectionVarsPart::PostResponse, post_id));

        // Auth fields for every scheme round-trip even when Bearer is active.
        send(&mut state, CollectionMsg::AuthTypeChanged("bearer".into()));
        send(&mut state, CollectionMsg::BearerTokenChanged("tok".into()));
        send(&mut state, CollectionMsg::BasicUserChanged("u".into()));
        send(&mut state, CollectionMsg::BasicPassChanged("p".into()));
        send(&mut state, CollectionMsg::ApiKeyNameChanged("X-Key".into()));
        send(&mut state, CollectionMsg::ApiKeyValueChanged("key".into()));
        send(&mut state, CollectionMsg::ApiKeyLocationChanged("query".into()));
        send(&mut state, CollectionMsg::CookieStringChanged("sid=1".into()));
        send(&mut state, CollectionMsg::JwtSecretChanged("secret".into()));
        send(&mut state, CollectionMsg::JwtSubjectChanged("sub".into()));

        // Script and test editors sync on Save.
        {
            let page = state.collection_page.as_mut().unwrap();
            page.pre_request_editor = iced::widget::text_editor::Content::with_text("print(\"pre\")");
            page.post_response_editor = iced::widget::text_editor::Content::with_text("print(\"post\")");
            page.tests_editor = iced::widget::text_editor::Content::with_text("test(\"ok\", true)");
        }

        // Protobuf files and import paths.
        send(&mut state, CollectionMsg::ProtoFileAdded);
        send(&mut state, CollectionMsg::ProtoFileChanged(0, "api.proto".into()));
        send(&mut state, CollectionMsg::ImportPathAdded);
        send(&mut state, CollectionMsg::ImportPathChanged(0, "proto/inc".into()));
        send(&mut state, CollectionMsg::ImportPathToggled(0));

        // Settings subpages.
        send(&mut state, CollectionMsg::PresetRequestTypeChanged(crate::domain::collection::PresetRequestType::Graphql));
        send(&mut state, CollectionMsg::PresetRequestUrlChanged("https://api.test".into()));
        send(&mut state, CollectionMsg::PresetEnvironmentChanged(Some("Prod".into())));
        send(&mut state, CollectionMsg::EnvFileChanged("  .env.local  ".into()));
        send(&mut state, CollectionMsg::ProxyModeChanged(crate::domain::collection::ProxyMode::Custom));
        send(&mut state, CollectionMsg::ProxyProtocolChanged("https".into()));
        send(&mut state, CollectionMsg::ProxyHostnameChanged("proxy.test".into()));
        send(&mut state, CollectionMsg::ProxyPortChanged("8443".into()));
        send(&mut state, CollectionMsg::ProxyAuthToggled);
        send(&mut state, CollectionMsg::ProxyUsernameChanged("user".into()));
        send(&mut state, CollectionMsg::ProxyPasswordChanged("pass".into()));
        send(&mut state, CollectionMsg::ProxyBypassChanged("localhost".into()));
        send(&mut state, CollectionMsg::CertAdded);
        send(&mut state, CollectionMsg::CertDomainChanged(0, "*.api.test".into()));
        send(&mut state, CollectionMsg::CertTypeChanged(0, ClientCertificateType::Pfx));
        send(&mut state, CollectionMsg::CertPfxFilePathChanged(0, "client.pfx".into()));
        send(&mut state, CollectionMsg::CertPassphraseChanged(0, "phrase".into()));
        send(&mut state, CollectionMsg::CertDisabledToggled(0));
        send(&mut state, CollectionMsg::HttpVersionChanged(crate::domain::collection::HttpVersionMode::Http2));
        send(&mut state, CollectionMsg::GraphqlVersionChanged(crate::domain::collection::HttpVersionMode::Http1));
        send(&mut state, CollectionMsg::TagsChanged(" smoke , auth, ".into()));

        // Reopening the same collection keeps the draft until Save writes
        // every surface atomically.
        assert!(state.collection_page.as_ref().unwrap().dirty);
        assert!(open_collection(&mut state, &id, None));
        assert!(state.collection_page.as_ref().unwrap().dirty);
        assert_eq!(state.collection_page.as_ref().unwrap().draft.headers.len(), 2);
        assert!(state.collections[0].settings.is_none(), "nothing saved yet");

        send(&mut state, CollectionMsg::Saved);
        assert!(!state.collection_page.as_ref().unwrap().dirty);
        assert!(state.collections[0].settings.is_some(), "saved atomically");
        assert_eq!(state.collections[0].tags, ["smoke", "auth"]);

        let other_id = push_collection(&mut state, "Other");
        assert!(open_collection(&mut state, &other_id, None));
        assert_eq!(state.collection_page.as_ref().unwrap().collection_id, other_id);
        assert!(!state.collection_page.as_ref().unwrap().dirty);

        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        let collection = &reloaded.collections[0];
        assert_eq!(collection.tags, ["smoke", "auth"]);
        assert_eq!(collection.variables.len(), 1);
        assert_eq!(
            (collection.variables[0].key.as_str(), collection.variables[0].value.as_str()),
            ("base", "https://api.test")
        );
        let settings = collection.settings.as_ref().expect("settings persisted");
        assert_eq!(settings.headers.len(), 2);
        assert_eq!((settings.headers[0].key.as_str(), settings.headers[0].value.as_str(), settings.headers[0].enabled), ("X-Test", "1", true));
        assert_eq!((settings.headers[1].key.as_str(), settings.headers[1].enabled), ("X-Off", false));
        let post = &settings.response_vars[0];
        assert_eq!((post.key.as_str(), post.value.as_str(), post.secret), ("last", "id", true));
        assert_eq!(settings.auth.auth_type, AuthType::Bearer);
        assert_eq!(settings.auth.bearer_token, "tok");
        assert_eq!((settings.auth.basic_user.as_str(), settings.auth.basic_pass.as_str()), ("u", "p"));
        assert_eq!(settings.auth.api_key_name, "X-Key");
        assert_eq!(settings.auth.api_key_location, crate::domain::request::ApiKeyLocation::Query);
        assert_eq!(settings.auth.cookie_string, "sid=1");
        assert_eq!((settings.auth.jwt_secret.as_str(), settings.auth.jwt_subject.as_str()), ("secret", "sub"));
        assert_eq!(settings.scripts.pre_request, "print(\"pre\")");
        assert_eq!(settings.scripts.post_response, "print(\"post\")");
        assert_eq!(settings.tests, "test(\"ok\", true)");
        assert_eq!(settings.protobuf.proto_files, ["api.proto"]);
        assert_eq!((settings.protobuf.import_paths[0].path.as_str(), settings.protobuf.import_paths[0].enabled), ("proto/inc", false));
        assert_eq!(settings.presets.request_type, crate::domain::collection::PresetRequestType::Graphql);
        assert_eq!(settings.presets.request_url, "https://api.test");
        assert_eq!(settings.presets.default_environment.as_deref(), Some("Prod"));
        assert_eq!(settings.env_file, ".env.local");
        assert_eq!(settings.proxy.mode, crate::domain::collection::ProxyMode::Custom);
        assert_eq!((settings.proxy.protocol.as_str(), settings.proxy.hostname.as_str()), ("https", "proxy.test"));
        assert_eq!((settings.proxy.port.as_str(), settings.proxy.auth_enabled), ("8443", true));
        assert_eq!((settings.proxy.username.as_str(), settings.proxy.password.as_str()), ("user", "pass"));
        assert_eq!(settings.proxy.bypass_proxy, "localhost");
        let cert = &settings.client_certificates[0];
        assert_eq!((cert.domain.as_str(), cert.cert_type), ("*.api.test", ClientCertificateType::Pfx));
        assert_eq!((cert.pfx_file_path.as_str(), cert.passphrase.as_str(), cert.disabled), ("client.pfx", "phrase", true));
        assert_eq!(settings.request_settings.http_version, crate::domain::collection::HttpVersionMode::Http2);
        assert_eq!(settings.request_settings.graphql_version, crate::domain::collection::HttpVersionMode::Http1);

        let mut reloaded = reloaded;
        assert!(open_collection(&mut reloaded, &id, None));
        send(&mut reloaded, CollectionMsg::Closed);
        assert!(reloaded.collection_page.is_none());
    }

    #[test]
    fn env_file_alone_is_a_collection_setting() {
        let dir = crate::test_support::TempDir::new("collection-env-file");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let id = push_collection(&mut state, "API");
        assert!(open_collection(&mut state, &id, None));
        assert!(!state.collection_page.as_ref().unwrap().has_settings());
        send(&mut state, CollectionMsg::EnvFileChanged("  .env.local  ".into()));
        assert!(state.collection_page.as_ref().unwrap().has_settings());
        send(&mut state, CollectionMsg::Saved);
        let settings = state.collections[0]
            .settings
            .as_ref()
            .expect("env_file stores settings");
        assert_eq!(settings.env_file, ".env.local");
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(
            reloaded.collections[0].settings.as_ref().unwrap().env_file,
            ".env.local"
        );
    }

    #[test]
    fn collection_oauth2_and_aws_auth_edits_persist() {
        use crate::domain::request::{OAuth2Grant, TokenPlacement};
        use crate::message::{
            AwsV4Field, KvField, OAuth2ExtraParamAction as Extra, OAuth2Field,
        };

        let dir = crate::test_support::TempDir::new("collection-auth-oauth2");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let id = push_collection(&mut state, "API");
        assert!(open_collection(&mut state, &id, None));

        send(&mut state, CollectionMsg::AuthTypeChanged("oauth2".into()));
        send(&mut state, CollectionMsg::OAuth2GrantChanged("password".into()));
        for (field, value) in [
            (OAuth2Field::AuthorizationUrl, "https://auth.test/authorize"),
            (OAuth2Field::AccessTokenUrl, "https://auth.test/token"),
            (OAuth2Field::RefreshTokenUrl, "https://auth.test/refresh"),
            (OAuth2Field::ClientId, "client-id"),
            (OAuth2Field::ClientSecret, "client-secret"),
            (OAuth2Field::Scope, "read write"),
            (OAuth2Field::Username, "alice"),
            (OAuth2Field::Password, "password"),
            (OAuth2Field::RedirectUri, "https://app.test/cb"),
            (OAuth2Field::TokenId, "storefront"),
            (OAuth2Field::TokenPrefix, "Token"),
            (OAuth2Field::TokenParam, "token"),
            (OAuth2Field::AccessToken, "access-token"),
            (OAuth2Field::RefreshToken, "refresh-token"),
        ] {
            send(
                &mut state,
                CollectionMsg::OAuth2FieldChanged(field, value.into()),
            );
        }
        send(&mut state, CollectionMsg::OAuth2PlacementChanged("url".into()));
        send(&mut state, CollectionMsg::OAuth2AutoFetchToggled);
        send(&mut state, CollectionMsg::OAuth2AutoRefreshToggled);

        send(
            &mut state,
            CollectionMsg::OAuth2ExtraParams(Extra::Appended(KvField::Key, "audience".into())),
        );
        let extra_id = state.collection_page.as_ref().unwrap().draft.auth.oauth2_extra_params[0]
            .id
            .clone();
        send(
            &mut state,
            CollectionMsg::OAuth2ExtraParams(Extra::ValueChanged(
                extra_id.clone(),
                "storefront".into(),
            )),
        );
        send(
            &mut state,
            CollectionMsg::OAuth2ExtraParams(Extra::Appended(KvField::Key, "drop".into())),
        );
        let drop_id = state.collection_page.as_ref().unwrap().draft.auth.oauth2_extra_params[1]
            .id
            .clone();
        send(
            &mut state,
            CollectionMsg::OAuth2ExtraParams(Extra::Removed(drop_id)),
        );
        assert_eq!(
            state.collection_page.as_ref().unwrap().draft.auth.oauth2_extra_params.len(),
            1
        );

        send(&mut state, CollectionMsg::OAuth2ClearCache);
        {
            let draft = &state.collection_page.as_ref().unwrap().draft.auth;
            assert_eq!(draft.oauth2_access_token, "");
            assert_eq!(draft.oauth2_refresh_token, "");
        }
        send(
            &mut state,
            CollectionMsg::OAuth2FieldChanged(OAuth2Field::AccessToken, "access-token".into()),
        );
        send(
            &mut state,
            CollectionMsg::OAuth2FieldChanged(OAuth2Field::RefreshToken, "refresh-token".into()),
        );

        for (field, value) in [
            (AwsV4Field::AccessKeyId, "AKIAEXAMPLE"),
            (AwsV4Field::SecretAccessKey, "aws-secret"),
            (AwsV4Field::SessionToken, "aws-session"),
            (AwsV4Field::Region, "us-east-1"),
            (AwsV4Field::Service, "execute-api"),
            (AwsV4Field::ProfileName, "dev"),
        ] {
            send(
                &mut state,
                CollectionMsg::AwsV4FieldChanged(field, value.into()),
            );
        }

        send(&mut state, CollectionMsg::Saved);
        drop(state);

        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        let auth = &reloaded.collections[0]
            .settings
            .as_ref()
            .expect("settings persisted")
            .auth;
        assert_eq!(auth.auth_type, AuthType::OAuth2);
        assert_eq!(auth.oauth2_grant, OAuth2Grant::Password);
        assert_eq!(auth.oauth2_authorization_url, "https://auth.test/authorize");
        assert_eq!(auth.oauth2_access_token_url, "https://auth.test/token");
        assert_eq!(auth.oauth2_refresh_token_url, "https://auth.test/refresh");
        assert_eq!(auth.oauth2_client_id, "client-id");
        assert_eq!(auth.oauth2_client_secret, "client-secret");
        assert_eq!(auth.oauth2_scope, "read write");
        assert_eq!(auth.oauth2_username, "alice");
        assert_eq!(auth.oauth2_password, "password");
        assert_eq!(auth.oauth2_redirect_uri, "https://app.test/cb");
        assert_eq!(auth.oauth2_token_id, "storefront");
        assert_eq!(auth.oauth2_token_placement, TokenPlacement::Url);
        assert_eq!(auth.oauth2_token_prefix, "Token");
        assert_eq!(auth.oauth2_token_param, "token");
        assert!(auth.oauth2_auto_fetch && auth.oauth2_auto_refresh);
        assert_eq!(auth.oauth2_access_token, "access-token");
        assert_eq!(auth.oauth2_refresh_token, "refresh-token");
        assert_eq!(auth.oauth2_extra_params.len(), 1);
        assert_eq!(
            (
                auth.oauth2_extra_params[0].key.as_str(),
                auth.oauth2_extra_params[0].value.as_str(),
                auth.oauth2_extra_params[0].enabled,
            ),
            ("audience", "storefront", true)
        );
        assert_eq!(auth.aws_access_key_id, "AKIAEXAMPLE");
        assert_eq!(auth.aws_secret_access_key, "aws-secret");
        assert_eq!(auth.aws_session_token, "aws-session");
        assert_eq!(auth.aws_region, "us-east-1");
        assert_eq!(auth.aws_service, "execute-api");
        assert_eq!(auth.aws_profile_name, "dev");
    }

    #[test]
    fn an_empty_collection_saves_no_settings_row() {
        let dir = crate::test_support::TempDir::new("collection-page-empty");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let id = push_collection(&mut state, "API");
        assert!(open_collection(&mut state, &id, None));
        send(&mut state, CollectionMsg::HeaderAppended(crate::message::KvField::Key, "   ".into()));
        send(&mut state, CollectionMsg::Saved);
        assert!(state.collections[0].settings.is_none());
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert!(reloaded.collections[0].settings.is_none());
    }

    fn push_request(
        state: &mut AppState,
        collection_id: &str,
        name: &str,
        accept_invalid_certs: Option<bool>,
    ) -> rustman_core::domain::collection::SavedRequest {
        let mut request =
            rustman_core::domain::collection::SavedRequest::new_in(collection_id.into(), name.into());
        request.url = "https://api.test/data".into();
        request.accept_invalid_certs = accept_invalid_certs;
        state.write(vec![Change::PutRequest(Box::new(request.clone()))]);
        state
            .requests
            .entry(collection_id.to_owned())
            .or_default()
            .push(request.clone());
        request
    }

    #[test]
    fn saving_a_changed_collection_certificate_policy_propagates_to_requests_and_tabs() {
        let dir = crate::test_support::TempDir::new("collection-tls-propagate");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let id = push_collection(&mut state, "API");
        let saved = push_request(&mut state, &id, "Override", Some(false));
        push_request(&mut state, &id, "Inherit", None);
        state.tabs.open_request(&saved);
        assert_eq!(state.tabs.active_tab().accept_invalid_certs, Some(false));

        assert!(open_collection(&mut state, &id, Some(CollectionTab::Settings)));
        assert!(!state.collection_page.as_ref().unwrap().has_settings());
        send(&mut state, CollectionMsg::AcceptInvalidCertsToggled);
        assert_eq!(
            state.collection_page.as_ref().unwrap().draft.accept_invalid_certs,
            Some(true)
        );
        assert!(state.collections[0].settings.is_none(), "still a draft");
        send(&mut state, CollectionMsg::Saved);

        let settings = state.collections[0].settings.as_ref().expect("settings saved");
        assert_eq!(settings.accept_invalid_certs, Some(true));
        assert!(state.requests[&id]
            .iter()
            .all(|r| r.accept_invalid_certs == Some(true)));
        let tab = state
            .tabs
            .tabs
            .iter()
            .find(|t| t.saved_as.as_ref().is_some_and(|(_, rid)| rid == &saved.id))
            .unwrap();
        assert_eq!(tab.accept_invalid_certs, Some(true));
        assert!(!tab.modified, "the saved request was updated with it");

        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(
            reloaded.collections[0]
                .settings
                .as_ref()
                .unwrap()
                .accept_invalid_certs,
            Some(true)
        );
        assert!(reloaded.requests[&id]
            .iter()
            .all(|r| r.accept_invalid_certs == Some(true)));

        let mut reloaded = reloaded;
        assert!(open_collection(&mut reloaded, &id, None));
        send(&mut reloaded, CollectionMsg::AcceptInvalidCertsReset);
        assert_eq!(
            reloaded.collection_page.as_ref().unwrap().draft.accept_invalid_certs,
            None
        );
        send(&mut reloaded, CollectionMsg::Saved);
        assert!(reloaded.collections[0].settings.is_none(), "back to inheriting");
        assert!(reloaded.requests[&id]
            .iter()
            .all(|r| r.accept_invalid_certs.is_none()));
    }

    #[test]
    fn saving_unrelated_collection_settings_keeps_request_certificate_overrides() {
        let dir = crate::test_support::TempDir::new("collection-tls-unchanged");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let mut collection = crate::domain::collection::Collection::new("API".into());
        collection.settings = Some(Box::new(
            crate::domain::collection::CollectionSettings {
                accept_invalid_certs: Some(true),
                ..Default::default()
            },
        ));
        let id = collection.id.clone();
        state.write(vec![Change::PutCollection(collection.clone())]);
        state.collections.push(collection);
        let saved = push_request(&mut state, &id, "Override", Some(false));
        state.tabs.open_request(&saved);

        assert!(open_collection(&mut state, &id, Some(CollectionTab::Settings)));
        send(&mut state, CollectionMsg::TagsChanged("smoke".into()));
        send(&mut state, CollectionMsg::Saved);

        assert_eq!(
            state.collections[0]
                .settings
                .as_ref()
                .unwrap()
                .accept_invalid_certs,
            Some(true)
        );
        assert_eq!(state.requests[&id][0].accept_invalid_certs, Some(false));
        assert_eq!(state.tabs.active_tab().accept_invalid_certs, Some(false));
    }

    #[test]
    fn collection_tls_toggle_starts_from_the_effective_global_setting() {
        let dir = crate::test_support::TempDir::new("collection-tls-global");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        state.tls_options.accept_invalid_certs = true;
        let id = push_collection(&mut state, "API");
        assert!(open_collection(&mut state, &id, Some(CollectionTab::Settings)));
        send(&mut state, CollectionMsg::AcceptInvalidCertsToggled);
        assert_eq!(
            state.collection_page.as_ref().unwrap().draft.accept_invalid_certs,
            Some(false),
            "global on → collection override off"
        );
        send(&mut state, CollectionMsg::AcceptInvalidCertsReset);
        assert_eq!(
            state.collection_page.as_ref().unwrap().draft.accept_invalid_certs,
            None
        );
    }
}
