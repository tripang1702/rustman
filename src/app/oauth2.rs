//! OAuth 2.0 token fetching for the app's manual "Get Access Token" button
//! and the token-cache helpers shared by the request, collection and folder
//! auth forms.

use iced::Task;
use rustman_core::domain::collection::{CollectionAuth, SavedRequest};
use rustman_core::domain::model::{Auth, OAuth2Auth, Request};

use crate::app::AppState;
use crate::message::{AppMsg, Message, OAuth2TokenTarget};
use crate::services::http::{fetch_oauth2_token, token_key};

/// The OAuth 2.0 auth of the active tab, with variables resolved.
pub(crate) fn resolved_tab_oauth2(state: &AppState, tab: &crate::state::tabs::RequestTabState) -> Option<OAuth2Auth<String>> {
    let model = tab.to_request();
    let scope = state.scope_for_tab(tab, state.active_env());
    extract_oauth2(model.resolve_in(&scope).auth)
}

/// A collection or folder auth with variables resolved in the scope it
/// applies to.
pub(crate) fn resolved_collection_oauth2(
    state: &AppState,
    collection_id: &str,
    group_id: Option<&str>,
    auth: &CollectionAuth,
) -> Option<OAuth2Auth<String>> {
    let mut request = Request::from(SavedRequest::new_in(collection_id.to_owned(), "OAuth 2.0".into()));
    request.auth = auth.to_auth_settings();
    request.group_id = group_id.map(ToOwned::to_owned).map(Into::into);
    let scope = state.scope_for(&request, state.active_env());
    extract_oauth2(request.resolve_in(&scope).auth)
}

fn extract_oauth2(auth: Auth<String>) -> Option<OAuth2Auth<String>> {
    match auth {
        Auth::OAuth2(auth) => Some(auth),
        _ => None,
    }
}

/// Fetches a token for `auth` and reports it back for `target`.
pub(crate) fn fetch_task(
    state: &AppState,
    auth: OAuth2Auth<String>,
    target: OAuth2TokenTarget,
) -> Task<Message> {
    let key = token_key(&auth);
    let proxy = match &target {
        OAuth2TokenTarget::Request(tab_id) => {
            let collection_id = state
                .tabs
                .tabs
                .iter()
                .find(|tab| &tab.id == tab_id)
                .and_then(|tab| {
                    tab.saved_as
                        .as_ref()
                        .map(|(collection, _)| collection.clone())
                        .or_else(|| tab.scope_collection_id.clone())
                });
            state.proxy_for_collection(collection_id.as_deref())
        }
        OAuth2TokenTarget::Collection(id) => state.proxy_for_collection(Some(id)),
        OAuth2TokenTarget::Folder(group_id) => {
            let collection_id = collection_of_group(state, group_id);
            state.proxy_for_collection(collection_id.as_deref())
        }
    };
    let client = match state.http_for(&proxy) {
        Ok(client) => client,
        Err(error) => {
            return Task::done(Message::App(AppMsg::OAuth2TokenFetched {
                target,
                result: Err(format!("Couldn't set up the HTTP client: {error}")),
            }));
        }
    };
    let cache = state.token_cache.clone();
    let now = rustman_core::time::now_millis();
    Task::perform(
        async move {
            let result = fetch_oauth2_token(&client, &auth, now).await;
            if let Ok(token) = &result {
                cache.insert(key, token.clone());
            }
            result
        },
        move |result| {
            Message::App(AppMsg::OAuth2TokenFetched {
                target: target.clone(),
                result,
            })
        },
    )
}

/// Drops the cached token for a collection/folder auth, if it is OAuth 2.0.
pub(crate) fn forget_collection_token(
    state: &AppState,
    collection_id: &str,
    group_id: Option<&str>,
    auth: &CollectionAuth,
) {
    if let Some(resolved) = resolved_collection_oauth2(state, collection_id, group_id, auth) {
        state.token_cache.remove(&token_key(&resolved));
    }
}

/// Drops the active tab's cached OAuth 2.0 token, if it has one.
pub(crate) fn forget_tab_token(state: &AppState, tab: &crate::state::tabs::RequestTabState) {
    if let Some(resolved) = resolved_tab_oauth2(state, tab) {
        state.token_cache.remove(&token_key(&resolved));
    }
}

/// Focuses the key or value cell of a key-value row, cursor at the end.
pub(crate) fn focus_row(row_id: &str, field: crate::message::KvField) -> Task<Message> {
    let id = crate::ui::components::kv_table::input_id(row_id, field);
    iced::widget::operation::focus(id.clone()).chain(iced::widget::operation::move_cursor_to_end(id))
}

/// The id of the collection a folder belongs to, walking its parents.
pub(crate) fn collection_of_group(state: &AppState, group_id: &str) -> Option<String> {
    let mut current = group_id.to_owned();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..=state.groups.len() {
        if !seen.insert(current.clone()) {
            return None;
        }
        let group = state.groups.iter().find(|g| g.id == current)?;
        if group.parent_is_collection {
            return Some(group.parent_id.clone());
        }
        current = group.parent_id.clone();
    }
    None
}

/// Applies a text-field edit from the OAuth 2.0 form to a collection/folder
/// auth.
pub(crate) fn apply_oauth2_field(
    auth: &mut CollectionAuth,
    field: crate::message::OAuth2Field,
    value: String,
) {
    use crate::message::OAuth2Field as F;
    match field {
        F::AuthorizationUrl => auth.oauth2_authorization_url = value,
        F::AccessTokenUrl => auth.oauth2_access_token_url = value,
        F::RefreshTokenUrl => auth.oauth2_refresh_token_url = value,
        F::ClientId => auth.oauth2_client_id = value,
        F::ClientSecret => auth.oauth2_client_secret = value,
        F::Scope => auth.oauth2_scope = value,
        F::Username => auth.oauth2_username = value,
        F::Password => auth.oauth2_password = value,
        F::RedirectUri => auth.oauth2_redirect_uri = value,
        F::TokenId => auth.oauth2_token_id = value,
        F::TokenPrefix => auth.oauth2_token_prefix = value,
        F::TokenParam => auth.oauth2_token_param = value,
        F::AccessToken => auth.oauth2_access_token = value,
        F::RefreshToken => auth.oauth2_refresh_token = value,
    }
}

/// Applies a text-field edit from the AWS SigV4 form to a collection/folder
/// auth.
pub(crate) fn apply_aws_v4_field(
    auth: &mut CollectionAuth,
    field: crate::message::AwsV4Field,
    value: String,
) {
    use crate::message::AwsV4Field as F;
    match field {
        F::AccessKeyId => auth.aws_access_key_id = value,
        F::SecretAccessKey => auth.aws_secret_access_key = value,
        F::SessionToken => auth.aws_session_token = value,
        F::Region => auth.aws_region = value,
        F::Service => auth.aws_service = value,
        F::ProfileName => auth.aws_profile_name = value,
    }
}

/// Clears the stored OAuth 2.0 token fields on a collection/folder auth.
pub(crate) fn clear_oauth2_token(auth: &mut CollectionAuth) {
    auth.oauth2_access_token.clear();
    auth.oauth2_refresh_token.clear();
    auth.oauth2_expires_at = 0;
}

/// Stores a fetched token's fields on a collection/folder auth.
pub(crate) fn store_oauth2_token(
    auth: &mut CollectionAuth,
    token: rustman_core::domain::model::OAuth2Token,
) {
    auth.oauth2_access_token = token.access_token;
    if !token.refresh_token.is_empty() {
        auth.oauth2_refresh_token = token.refresh_token;
    }
    auth.oauth2_expires_at = token.expires_at;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::collection::Collection;
    use crate::domain::request::AuthType;
    use crate::message::{AppMsg, OAuth2TokenTarget};
    use rustman_core::domain::model::OAuth2Token;
    use rustman_core::store::Change;

    fn send_app(state: &mut AppState, msg: AppMsg) {
        let _ = crate::app::update::update(state, Message::App(msg));
    }

    #[test]
    fn a_fetched_token_lands_on_the_matching_tab_and_leaves_others_alone() {
        let dir = crate::test_support::TempDir::new("oauth2-tab-token");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab_id = state.tabs.active_tab().id.clone();
        send_app(
            &mut state,
            AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Request(tab_id.clone()),
                result: Ok(OAuth2Token {
                    access_token: "tab-token".into(),
                    refresh_token: "tab-refresh".into(),
                    expires_at: 42,
                }),
            },
        );
        {
            let tab = state.tabs.active_tab();
            assert_eq!(tab.oauth2_access_token, "tab-token");
            assert_eq!(tab.oauth2_refresh_token, "tab-refresh");
            assert_eq!(tab.oauth2_expires_at, 42);
            assert!(tab.modified);
        }
        assert_eq!(
            state.status_message.as_deref(),
            Some("OAuth 2.0 access token fetched")
        );

        send_app(
            &mut state,
            AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Request("other-tab".into()),
                result: Ok(OAuth2Token {
                    access_token: "wrong".into(),
                    refresh_token: "wrong".into(),
                    expires_at: 99,
                }),
            },
        );
        let tab = state.tabs.active_tab();
        assert_eq!(tab.oauth2_access_token, "tab-token");
        assert_eq!(tab.oauth2_expires_at, 42);

        send_app(
            &mut state,
            AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Request(tab_id),
                result: Err("token endpoint refused the client".into()),
            },
        );
        assert_eq!(
            state.status_message.as_deref(),
            Some("token endpoint refused the client")
        );
    }

    #[test]
    fn a_fetched_token_lands_on_the_open_collection_page_only() {
        let dir = crate::test_support::TempDir::new("oauth2-collection-token");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let collection = Collection::new("API".into());
        let id = collection.id.clone();
        state.write(vec![Change::PutCollection(collection.clone())]);
        state.collections.push(collection.clone());
        state.collection_page = Some(crate::state::collection_page::CollectionPageState::load(
            &collection,
        ));
        state
            .collection_page
            .as_mut()
            .unwrap()
            .draft
            .auth
            .auth_type = AuthType::OAuth2;

        send_app(
            &mut state,
            AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Collection(id.clone()),
                result: Ok(OAuth2Token {
                    access_token: "page-token".into(),
                    refresh_token: "".into(),
                    expires_at: 0,
                }),
            },
        );
        {
            let page = state.collection_page.as_ref().unwrap();
            assert_eq!(page.draft.auth.oauth2_access_token, "page-token");
            assert_eq!(page.draft.auth.oauth2_refresh_token, "");
            assert_eq!(page.draft.auth.oauth2_expires_at, 0);
            assert!(page.dirty);
        }
        send_app(
            &mut state,
            AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Collection("other-collection".into()),
                result: Ok(OAuth2Token {
                    access_token: "wrong".into(),
                    refresh_token: "wrong".into(),
                    expires_at: 99,
                }),
            },
        );
        let page = state.collection_page.as_ref().unwrap();
        assert_eq!(page.draft.auth.oauth2_access_token, "page-token");
        assert_eq!(page.draft.auth.oauth2_expires_at, 0);

        // A refresh response without a new refresh token keeps the old one.
        state.collection_page.as_mut().unwrap().draft.auth.oauth2_refresh_token = "keep-me".into();
        send_app(
            &mut state,
            AppMsg::OAuth2TokenFetched {
                target: OAuth2TokenTarget::Collection(id),
                result: Ok(OAuth2Token {
                    access_token: "second-token".into(),
                    refresh_token: "".into(),
                    expires_at: 7,
                }),
            },
        );
        let auth = &state.collection_page.as_ref().unwrap().draft.auth;
        assert_eq!(auth.oauth2_access_token, "second-token");
        assert_eq!(auth.oauth2_refresh_token, "keep-me");
        assert_eq!(auth.oauth2_expires_at, 7);
    }
}
