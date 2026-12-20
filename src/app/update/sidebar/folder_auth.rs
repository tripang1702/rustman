//! The folder auth dialog: the scheme requests in a folder inherit when
//! they choose `Inherit`. `Inherit` in the dialog stores no auth, so the
//! chain continues to the parent folder, then the collection.

use rustman_core::domain::request::{ApiKeyLocation, AuthType};
use rustman_core::store::Change;

use crate::app::AppState;
use crate::message::{FolderAuthDialogMsg, SidebarMsg};
use crate::state::sidebar::FolderAuthDialog;

pub(super) fn handle(state: &mut AppState, msg: SidebarMsg) {
    match msg {
        SidebarMsg::FolderAuthOpened(id) => open(state, id),
        SidebarMsg::FolderAuthDialog(msg) => dialog(state, msg),
        _ => {}
    }
}

fn open(state: &mut AppState, id: String) {
    state.sidebar.context_menu = None;
    state.chrome.open_menu = None;
    if let Some(group) = state.groups.iter().find(|g| g.id == id) {
        let mut auth = group.auth.clone().unwrap_or_default();
        if group.auth.is_none() {
            auth.auth_type = AuthType::Inherit;
        }
        state.sidebar.folder_auth_dialog = Some(FolderAuthDialog { id, auth });
    }
}

fn dialog(state: &mut AppState, msg: FolderAuthDialogMsg) {
    let Some(dialog) = state.sidebar.folder_auth_dialog.as_mut() else { return };
    match msg {
        FolderAuthDialogMsg::Closed => {
            state.sidebar.folder_auth_dialog = None;
            return;
        }
        FolderAuthDialogMsg::AuthTypeChanged(id) => {
            dialog.auth.auth_type = id.parse().unwrap_or(AuthType::None);
        }
        FolderAuthDialogMsg::BearerTokenChanged(v) => dialog.auth.bearer_token = v,
        FolderAuthDialogMsg::BasicUserChanged(v) => dialog.auth.basic_user = v,
        FolderAuthDialogMsg::BasicPassChanged(v) => dialog.auth.basic_pass = v,
        FolderAuthDialogMsg::ApiKeyNameChanged(v) => dialog.auth.api_key_name = v,
        FolderAuthDialogMsg::ApiKeyValueChanged(v) => dialog.auth.api_key_value = v,
        FolderAuthDialogMsg::ApiKeyLocationChanged(v) => {
            dialog.auth.api_key_location = v.parse().unwrap_or(ApiKeyLocation::Header);
        }
        FolderAuthDialogMsg::CookieStringChanged(v) => dialog.auth.cookie_string = v,
        FolderAuthDialogMsg::JwtSecretChanged(v) => dialog.auth.jwt_secret = v,
        FolderAuthDialogMsg::JwtSubjectChanged(v) => dialog.auth.jwt_subject = v,
        FolderAuthDialogMsg::WsseUsernameChanged(v) => dialog.auth.wsse_username = v,
        FolderAuthDialogMsg::WssePasswordChanged(v) => dialog.auth.wsse_password = v,
    }
    persist(state);
}

fn persist(state: &mut AppState) {
    let Some(dialog) = &state.sidebar.folder_auth_dialog else { return };
    let stored = (dialog.auth.auth_type != AuthType::Inherit).then(|| dialog.auth.clone());
    if let Some(group) = state.groups.iter_mut().find(|g| g.id == dialog.id) {
        group.auth = stored.clone();
    }
    state.write(vec![Change::SetGroupAuth {
        id: dialog.id.clone(),
        auth: stored,
    }]);
}
