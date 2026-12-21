//! The folder auth dialog: the scheme requests in a folder inherit when
//! they choose `Inherit`. `Inherit` in the dialog stores no auth, so the
//! chain continues to the parent folder, then the collection.

use iced::Task;
use rustman_core::domain::request::{ApiKeyLocation, AuthType};
use rustman_core::store::Change;

use crate::app::AppState;
use crate::message::{
    FolderAuthDialogMsg, KvField, Message, OAuth2ExtraParamAction, OAuth2TokenTarget, SidebarMsg,
};
use crate::state::sidebar::FolderAuthDialog;

pub(super) fn handle(state: &mut AppState, msg: SidebarMsg) -> Task<Message> {
    match msg {
        SidebarMsg::FolderAuthOpened(id) => {
            open(state, id);
            Task::none()
        }
        SidebarMsg::FolderAuthDialog(msg) => dialog(state, msg),
        _ => Task::none(),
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
        state.sidebar.folder_auth_dialog = Some(FolderAuthDialog {
            id,
            auth,
            tags: group.tags.join(", "),
            pre_request_editor: iced::widget::text_editor::Content::with_text(
                &group.scripts.pre_request,
            ),
            post_response_editor: iced::widget::text_editor::Content::with_text(
                &group.scripts.post_response,
            ),
            tests_editor: iced::widget::text_editor::Content::with_text(&group.scripts.test),
        });
    }
}

fn dialog(state: &mut AppState, msg: FolderAuthDialogMsg) -> Task<Message> {
    let Some(dialog_id) = state
        .sidebar
        .folder_auth_dialog
        .as_ref()
        .map(|d| d.id.clone())
    else {
        return Task::none();
    };
    match msg {
        FolderAuthDialogMsg::Closed => {
            state.sidebar.folder_auth_dialog = None;
            return Task::none();
        }
        FolderAuthDialogMsg::OAuth2FetchToken => {
            let Some(auth) = state
                .sidebar
                .folder_auth_dialog
                .as_ref()
                .map(|d| d.auth.clone())
            else {
                return Task::none();
            };
            let collection_id = crate::app::oauth2::collection_of_group(state, &dialog_id);
            let resolved = collection_id.as_deref().and_then(|cid| {
                crate::app::oauth2::resolved_collection_oauth2(
                    state,
                    cid,
                    Some(&dialog_id),
                    &auth,
                )
            });
            let Some(resolved) = resolved else {
                state.status_message =
                    Some("Choose OAuth 2.0 auth and fill in its fields first.".to_owned());
                return Task::none();
            };
            return crate::app::oauth2::fetch_task(
                state,
                resolved,
                OAuth2TokenTarget::Folder(dialog_id),
            );
        }
        FolderAuthDialogMsg::OAuth2ClearCache => {
            let Some(auth) = state
                .sidebar
                .folder_auth_dialog
                .as_ref()
                .map(|d| d.auth.clone())
            else {
                return Task::none();
            };
            if let Some(cid) = crate::app::oauth2::collection_of_group(state, &dialog_id) {
                crate::app::oauth2::forget_collection_token(state, &cid, Some(&dialog_id), &auth);
            }
            if let Some(dialog) = state.sidebar.folder_auth_dialog.as_mut() {
                crate::app::oauth2::clear_oauth2_token(&mut dialog.auth);
            }
            persist(state);
            state.status_message = Some("OAuth 2.0 token cache cleared".to_owned());
            return Task::none();
        }
        msg => {
            let Some(dialog) = state.sidebar.folder_auth_dialog.as_mut() else {
                return Task::none();
            };
            let mut focus = None;
            match msg {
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
                FolderAuthDialogMsg::DigestUsernameChanged(v) => dialog.auth.digest_username = v,
                FolderAuthDialogMsg::DigestPasswordChanged(v) => dialog.auth.digest_password = v,
                FolderAuthDialogMsg::NtlmUsernameChanged(v) => dialog.auth.ntlm_username = v,
                FolderAuthDialogMsg::NtlmPasswordChanged(v) => dialog.auth.ntlm_password = v,
                FolderAuthDialogMsg::NtlmDomainChanged(v) => dialog.auth.ntlm_domain = v,
                FolderAuthDialogMsg::OAuth2GrantChanged(v) => {
                    dialog.auth.oauth2_grant = v.parse().unwrap_or_default();
                }
                FolderAuthDialogMsg::OAuth2FieldChanged(field, v) => {
                    crate::app::oauth2::apply_oauth2_field(&mut dialog.auth, field, v);
                }
                FolderAuthDialogMsg::OAuth2PlacementChanged(v) => {
                    dialog.auth.oauth2_token_placement = v.parse().unwrap_or_default();
                }
                FolderAuthDialogMsg::OAuth2AutoFetchToggled => {
                    dialog.auth.oauth2_auto_fetch = !dialog.auth.oauth2_auto_fetch;
                }
                FolderAuthDialogMsg::OAuth2AutoRefreshToggled => {
                    dialog.auth.oauth2_auto_refresh = !dialog.auth.oauth2_auto_refresh;
                }
                FolderAuthDialogMsg::OAuth2ExtraParams(action) => {
                    use OAuth2ExtraParamAction as A;
                    let rows = &mut dialog.auth.oauth2_extra_params;
                    match action {
                        A::Appended(field, text) => {
                            rows.push(crate::domain::request::KeyValue::new_empty());
                            let row = rows.last_mut().expect("just pushed");
                            match field {
                                KvField::Key => row.key = text,
                                KvField::Value => row.value = text,
                            }
                            focus = Some((row.id.clone(), field));
                        }
                        A::Toggled(id) => {
                            if let Some(row) = rows.iter_mut().find(|r| r.id == id) {
                                row.enabled = !row.enabled;
                            }
                        }
                        A::KeyChanged(id, v) => {
                            if let Some(row) = rows.iter_mut().find(|r| r.id == id) {
                                row.key = v;
                            }
                        }
                        A::ValueChanged(id, v) => {
                            if let Some(row) = rows.iter_mut().find(|r| r.id == id) {
                                row.value = v;
                            }
                        }
                        A::Removed(id) => rows.retain(|r| r.id != id),
                    }
                }
                FolderAuthDialogMsg::AwsV4FieldChanged(field, v) => {
                    crate::app::oauth2::apply_aws_v4_field(&mut dialog.auth, field, v);
                }
                FolderAuthDialogMsg::TagsChanged(v) => dialog.tags = v,
                FolderAuthDialogMsg::PreRequestEdited(action) => {
                    if !action.is_edit() {
                        dialog.pre_request_editor.perform(action);
                        return Task::none();
                    }
                    dialog.pre_request_editor.perform(action);
                }
                FolderAuthDialogMsg::PostResponseEdited(action) => {
                    if !action.is_edit() {
                        dialog.post_response_editor.perform(action);
                        return Task::none();
                    }
                    dialog.post_response_editor.perform(action);
                }
                FolderAuthDialogMsg::TestsEdited(action) => {
                    if !action.is_edit() {
                        dialog.tests_editor.perform(action);
                        return Task::none();
                    }
                    dialog.tests_editor.perform(action);
                }
                FolderAuthDialogMsg::OAuth2FetchToken
                | FolderAuthDialogMsg::OAuth2ClearCache
                | FolderAuthDialogMsg::Closed => {}
            }
            persist(state);
            match focus {
                Some((id, field)) => crate::app::oauth2::focus_row(&id, field),
                None => Task::none(),
            }
        }
    }
}

pub(crate) fn persist(state: &mut AppState) {
    let Some(dialog) = &state.sidebar.folder_auth_dialog else { return };
    let stored = (dialog.auth.auth_type != AuthType::Inherit).then(|| dialog.auth.clone());
    let tags = rustman_core::runner::parse_tag_list(&dialog.tags);
    let scripts = rustman_core::domain::model::Scripts {
        pre_request: dialog.pre_request_editor.text(),
        post_response: dialog.post_response_editor.text(),
        test: dialog.tests_editor.text(),
    };
    if let Some(group) = state.groups.iter_mut().find(|g| g.id == dialog.id) {
        group.auth = stored.clone();
        group.tags = tags.clone();
        group.scripts = scripts.clone();
    }
    state.write(vec![
        Change::SetGroupAuth {
            id: dialog.id.clone(),
            auth: stored.map(Box::new),
        },
        Change::SetGroupTags {
            id: dialog.id.clone(),
            tags,
        },
        Change::SetGroupScripts {
            id: dialog.id.clone(),
            scripts,
        },
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::collection::{Collection, CollectionAuth};
    use crate::domain::group::Group;
    use crate::domain::request::{AuthType, OAuth2Grant, TokenPlacement};
    use crate::message::{AppMsg, AwsV4Field, KvField, OAuth2Field};
    use rustman_core::domain::model::OAuth2Token;

    fn setup(label: &str) -> (crate::test_support::TempDir, AppState, String, String) {
        let dir = crate::test_support::TempDir::new(label);
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let collection = Collection::new("API".into());
        let collection_id = collection.id.clone();
        state.write(vec![Change::PutCollection(collection.clone())]);
        state.collections.push(collection);
        let group = Group::new(collection_id.clone(), true, "Folder".into(), 0);
        let group_id = group.id.clone();
        state.write(vec![Change::AddGroup(Box::new(group.clone()))]);
        state.groups.push(group);
        (dir, state, collection_id, group_id)
    }

    fn send(state: &mut AppState, msg: FolderAuthDialogMsg) {
        let _ = crate::app::update::update(
            state,
            Message::Sidebar(SidebarMsg::FolderAuthDialog(msg)),
        );
    }

    #[test]
    fn folder_scripts_are_saved_with_the_dialog() {
        use rustman_core::domain::model::Scripts;

        let (dir, mut state, _collection_id, group_id) = setup("folder-scripts");
        let _ = crate::app::update::update(
            &mut state,
            Message::Sidebar(SidebarMsg::FolderAuthOpened(group_id.clone())),
        );
        let dialog = state.sidebar.folder_auth_dialog.as_mut().unwrap();
        dialog.pre_request_editor =
            iced::widget::text_editor::Content::with_text("set_header(\"X-Folder\", \"1\")");
        dialog.post_response_editor =
            iced::widget::text_editor::Content::with_text("test(\"folder post\", true)");
        dialog.tests_editor =
            iced::widget::text_editor::Content::with_text("test(\"folder test\", true)");
        send(&mut state, FolderAuthDialogMsg::TagsChanged("smoke".into()));

        let expected = Scripts {
            pre_request: "set_header(\"X-Folder\", \"1\")".into(),
            post_response: "test(\"folder post\", true)".into(),
            test: "test(\"folder test\", true)".into(),
        };
        assert_eq!(state.groups[0].scripts, expected);
        assert_eq!(state.groups[0].tags, ["smoke"]);
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(reloaded.groups[0].scripts, expected);
        assert_eq!(reloaded.groups[0].tags, ["smoke"]);
    }

    #[test]
    fn folder_auth_edits_persist_oauth2_and_aws_settings() {
        let (dir, mut state, _collection_id, group_id) = setup("folder-auth-edit");
        send(&mut state, FolderAuthDialogMsg::Closed);
        let _ = crate::app::update::update(
            &mut state,
            Message::Sidebar(SidebarMsg::FolderAuthOpened(group_id.clone())),
        );
        let auth = state.sidebar.folder_auth_dialog.as_ref().unwrap().auth.clone();
        assert_eq!(auth.auth_type, AuthType::Inherit);

        send(&mut state, FolderAuthDialogMsg::AuthTypeChanged("oauth2".into()));
        send(&mut state, FolderAuthDialogMsg::OAuth2GrantChanged("password".into()));
        for (field, value) in [
            (OAuth2Field::AuthorizationUrl, "https://auth.test/authorize"),
            (OAuth2Field::AccessTokenUrl, "https://auth.test/token"),
            (OAuth2Field::RefreshTokenUrl, "https://auth.test/refresh"),
            (OAuth2Field::ClientId, "client-id"),
            (OAuth2Field::ClientSecret, "client-secret"),
            (OAuth2Field::Scope, "read"),
            (OAuth2Field::Username, "alice"),
            (OAuth2Field::Password, "password"),
            (OAuth2Field::RedirectUri, "https://app.test/cb"),
            (OAuth2Field::TokenId, "tokens"),
            (OAuth2Field::TokenPrefix, "Token"),
            (OAuth2Field::TokenParam, "token"),
            (OAuth2Field::AccessToken, "access-token"),
            (OAuth2Field::RefreshToken, "refresh-token"),
        ] {
            send(
                &mut state,
                FolderAuthDialogMsg::OAuth2FieldChanged(field, value.into()),
            );
        }
        send(&mut state, FolderAuthDialogMsg::OAuth2PlacementChanged("url".into()));
        send(&mut state, FolderAuthDialogMsg::OAuth2AutoFetchToggled);
        send(&mut state, FolderAuthDialogMsg::OAuth2AutoRefreshToggled);
        send(
            &mut state,
            FolderAuthDialogMsg::OAuth2ExtraParams(OAuth2ExtraParamAction::Appended(
                KvField::Key,
                "audience".into(),
            )),
        );
        let extra_id = state
            .sidebar
            .folder_auth_dialog
            .as_ref()
            .unwrap()
            .auth
            .oauth2_extra_params[0]
            .id
            .clone();
        send(
            &mut state,
            FolderAuthDialogMsg::OAuth2ExtraParams(OAuth2ExtraParamAction::ValueChanged(
                extra_id.clone(),
                "storefront".into(),
            )),
        );
        send(
            &mut state,
            FolderAuthDialogMsg::OAuth2ExtraParams(OAuth2ExtraParamAction::Toggled(extra_id.clone())),
        );
        send(
            &mut state,
            FolderAuthDialogMsg::OAuth2ExtraParams(OAuth2ExtraParamAction::Toggled(extra_id.clone())),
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
                FolderAuthDialogMsg::AwsV4FieldChanged(field, value.into()),
            );
        }

        send(&mut state, FolderAuthDialogMsg::TagsChanged(" smoke , folder ".into()));

        let stored = state.groups[0].auth.clone().expect("folder auth stored");
        assert_eq!(state.groups[0].tags, ["smoke", "folder"]);
        assert_eq!(stored.auth_type, AuthType::OAuth2);
        assert_eq!(stored.oauth2_grant, OAuth2Grant::Password);
        assert_eq!(stored.oauth2_client_id, "client-id");
        assert_eq!(stored.oauth2_client_secret, "client-secret");
        assert_eq!(stored.oauth2_token_placement, TokenPlacement::Url);
        assert!(stored.oauth2_auto_fetch && stored.oauth2_auto_refresh);
        assert_eq!(stored.oauth2_access_token, "access-token");
        assert_eq!(stored.oauth2_extra_params.len(), 1);
        assert_eq!(
            (
                stored.oauth2_extra_params[0].key.as_str(),
                stored.oauth2_extra_params[0].value.as_str(),
                stored.oauth2_extra_params[0].enabled,
            ),
            ("audience", "storefront", true)
        );
        assert_eq!(stored.aws_access_key_id, "AKIAEXAMPLE");
        assert_eq!(stored.aws_secret_access_key, "aws-secret");
        assert_eq!(stored.aws_session_token, "aws-session");
        assert_eq!(stored.aws_region, "us-east-1");
        assert_eq!(stored.aws_service, "execute-api");
        assert_eq!(stored.aws_profile_name, "dev");

        send(&mut state, FolderAuthDialogMsg::Closed);
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        let auth = reloaded.groups[0].auth.as_ref().expect("folder auth reloaded");
        assert_eq!(auth.auth_type, AuthType::OAuth2);
        assert_eq!(auth.oauth2_client_id, "client-id");
        assert_eq!(auth.aws_secret_access_key, "aws-secret");
        assert_eq!(reloaded.groups[0].tags, ["smoke", "folder"]);
    }

    #[test]
    fn oauth2_token_fetched_updates_only_the_matching_folder_dialog() {
        let (_dir, mut state, _collection_id, group_id) = setup("folder-auth-token");
        let _ = crate::app::update::update(
            &mut state,
            Message::Sidebar(SidebarMsg::FolderAuthOpened(group_id.clone())),
        );
        send(&mut state, FolderAuthDialogMsg::AuthTypeChanged("oauth2".into()));

        let token = OAuth2Token {
            access_token: "new-access".into(),
            refresh_token: "new-refresh".into(),
            expires_at: 42,
        };
        let _ = crate::app::update::update(
            &mut state,
            Message::App(AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Folder(group_id.clone()),
                result: Ok(token.clone()),
            }),
        );
        let dialog = state.sidebar.folder_auth_dialog.as_ref().unwrap();
        assert_eq!(dialog.auth.oauth2_access_token, "new-access");
        assert_eq!(dialog.auth.oauth2_refresh_token, "new-refresh");
        assert_eq!(dialog.auth.oauth2_expires_at, 42);
        let stored = state.groups[0].auth.as_ref().unwrap();
        assert_eq!(stored.oauth2_access_token, "new-access");
        assert_eq!(stored.oauth2_expires_at, 42);
        assert_eq!(
            state.status_message.as_deref(),
            Some("OAuth 2.0 access token fetched")
        );

        let _ = crate::app::update::update(
            &mut state,
            Message::App(AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Folder("other-folder".into()),
                result: Ok(OAuth2Token {
                    access_token: "wrong".into(),
                    refresh_token: "wrong".into(),
                    expires_at: 99,
                }),
            }),
        );
        let dialog = state.sidebar.folder_auth_dialog.as_ref().unwrap();
        assert_eq!(dialog.auth.oauth2_access_token, "new-access");
        assert_eq!(dialog.auth.oauth2_expires_at, 42, "another folder's token stays out");
        assert_eq!(state.groups[0].auth.as_ref().unwrap().oauth2_access_token, "new-access");

        let _ = crate::app::update::update(
            &mut state,
            Message::App(AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Folder(group_id),
                result: Err("token endpoint refused the client".into()),
            }),
        );
        assert_eq!(
            state.status_message.as_deref(),
            Some("token endpoint refused the client")
        );
    }

    #[test]
    fn choosing_inherit_clears_the_folder_auth() {
        let (_dir, mut state, _collection_id, group_id) = setup("folder-auth-inherit");
        let group = state.groups.iter_mut().find(|g| g.id == group_id).unwrap();
        group.auth = Some(CollectionAuth {
            auth_type: AuthType::Bearer,
            bearer_token: "tok".into(),
            ..CollectionAuth::default()
        });
        let _ = crate::app::update::update(
            &mut state,
            Message::Sidebar(SidebarMsg::FolderAuthOpened(group_id)),
        );
        send(&mut state, FolderAuthDialogMsg::AuthTypeChanged("inherit".into()));
        assert!(state.groups[0].auth.is_none());
    }
}
