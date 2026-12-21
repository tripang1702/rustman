//! Credentials stay in the local database: collection files in git hold
//! them blanked by [`rustman_core::secrets`], and loading a file back must
//! never let those blanks replace the values kept locally.

use std::collections::HashMap;

use rustman_core::domain::collection::CollectionAuth;
use rustman_core::domain::collection::SavedRequestSnapshot;
use rustman_core::domain::collection::{Collection, SavedRequest};
use rustman_core::domain::environment::EnvVariable;
use rustman_core::domain::group::{Group, ImportedCollection, ImportedGroup};
use rustman_core::domain::request::KeyValue;
use rustman_core::secrets::{is_secret_value, strip_collection_settings_secrets, strip_secrets};

/// Fills the secrets an incoming (pulled, checked out or restored)
/// collection lacks from `local`, the same collection's requests as stored
/// now.
///
/// A blank incoming secret never replaces a local one. A non-blank one, from
/// a commit made before secrets were stripped, fills only a blank local
/// field; a changed `{{variable}}` reference follows git. Header and cookie rows are
/// matched by id and merged only where stripping would have blanked them,
/// so other edits to them still come from git. The local URL, password and
/// all, is kept while git holds it as stripping leaves it.
pub fn keep_local_secrets(incoming: &mut ImportedCollection, local: &[SavedRequest]) {
    let local: HashMap<&str, &SavedRequest> = local.iter().map(|r| (r.id.as_str(), r)).collect();
    for_each_request(incoming, |theirs| {
        if let Some(mine) = local.get(theirs.id.as_str()) {
            merge(theirs, mine);
        }
    });
}

/// Restores local values of secret variables stripped from git, matching by
/// key. Other variable edits and secret flags follow git.
fn keep_variable_secrets(theirs: &mut [EnvVariable], mine: &[EnvVariable]) {
    for row in theirs.iter_mut().filter(|v| v.secret) {
        let key = row.key.trim();
        if let Some(local) = mine.iter().find(|m| m.secret && m.key.trim() == key) {
            keep(&mut row.value, &local.value);
        }
    }
}

/// The collection-settings counterpart of [`keep_local_secrets`]: local
/// auth, proxy and certificate secrets stay here while every other settings
/// change follows the incoming collection. The local folder path of a
/// folder-imported source stays too, since git files and exports omit it.
pub fn keep_local_collection_secrets(incoming: &mut ImportedCollection, local: &Collection) {
    if let Some(mine) = &local.source
        && let Some(local_folder) = &mine.local_folder
    {
        match &mut incoming.collection.source {
            Some(theirs) => theirs.local_folder = Some(local_folder.clone()),
            None => incoming.collection.source = Some(mine.clone()),
        }
    }
    keep_variable_secrets(&mut incoming.collection.variables, &local.variables);
    let (Some(theirs), Some(mine)) = (
        incoming.collection.settings.as_deref_mut(),
        local.settings.as_deref(),
    ) else {
        return;
    };
    keep_variable_secrets(&mut theirs.response_vars, &mine.response_vars);
    let mut stripped = mine.clone();
    strip_collection_settings_secrets(&mut stripped);
    keep(&mut theirs.auth.bearer_token, &mine.auth.bearer_token);
    keep(&mut theirs.auth.basic_pass, &mine.auth.basic_pass);
    keep(&mut theirs.auth.api_key_value, &mine.auth.api_key_value);
    keep(&mut theirs.auth.jwt_secret, &mine.auth.jwt_secret);
    keep(&mut theirs.auth.cookie_string, &mine.auth.cookie_string);
    keep(&mut theirs.auth.wsse_password, &mine.auth.wsse_password);
    keep(&mut theirs.auth.digest_password, &mine.auth.digest_password);
    keep(&mut theirs.auth.ntlm_password, &mine.auth.ntlm_password);
    keep(
        &mut theirs.auth.oauth2_client_secret,
        &mine.auth.oauth2_client_secret,
    );
    keep(&mut theirs.auth.oauth2_password, &mine.auth.oauth2_password);
    keep(
        &mut theirs.auth.oauth2_access_token,
        &mine.auth.oauth2_access_token,
    );
    keep(
        &mut theirs.auth.oauth2_refresh_token,
        &mine.auth.oauth2_refresh_token,
    );
    keep(
        &mut theirs.auth.aws_secret_access_key,
        &mine.auth.aws_secret_access_key,
    );
    keep(
        &mut theirs.auth.aws_session_token,
        &mine.auth.aws_session_token,
    );
    keep(&mut theirs.proxy.password, &mine.proxy.password);
    keep_rows(&mut theirs.headers, &mine.headers, &stripped.headers);
    for (index, cert) in theirs.client_certificates.iter_mut().enumerate() {
        let local_cert = mine
            .client_certificates
            .iter()
            .find(|c| c.domain == cert.domain && c.cert_type == cert.cert_type)
            .or_else(|| {
                mine.client_certificates
                    .get(index)
                    .filter(|c| c.cert_type == cert.cert_type)
            });
        if let Some(local_cert) = local_cert {
            keep(&mut cert.passphrase, &local_cert.passphrase);
        }
    }
}

/// The folder-auth counterpart: local folder auth secrets stay local while
/// every other folder change follows the incoming collection.
pub fn keep_local_group_secrets(incoming: &mut ImportedCollection, local: &[Group]) {
    fn walk(group: &mut ImportedGroup, local: &HashMap<&str, &Group>) {
        if let Some(mine) = local.get(group.id.as_str()) {
            keep_variable_secrets(&mut group.variables, &mine.variables);
            if let (Some(theirs), Some(mine)) = (&mut group.auth, &mine.auth) {
                keep_auth(theirs, mine);
            }
        }
        for child in &mut group.groups {
            walk(child, local);
        }
    }
    let local: HashMap<&str, &Group> = local.iter().map(|g| (g.id.as_str(), g)).collect();
    for group in &mut incoming.groups {
        walk(group, &local);
    }
}

fn keep_auth(theirs: &mut CollectionAuth, mine: &CollectionAuth) {
    keep(&mut theirs.bearer_token, &mine.bearer_token);
    keep(&mut theirs.basic_pass, &mine.basic_pass);
    keep(&mut theirs.api_key_value, &mine.api_key_value);
    keep(&mut theirs.jwt_secret, &mine.jwt_secret);
    keep(&mut theirs.cookie_string, &mine.cookie_string);
    keep(&mut theirs.wsse_password, &mine.wsse_password);
    keep(&mut theirs.digest_password, &mine.digest_password);
    keep(&mut theirs.ntlm_password, &mine.ntlm_password);
    keep_oauth2_aws(
        &mut theirs.oauth2_client_secret,
        &mut theirs.oauth2_password,
        &mut theirs.oauth2_access_token,
        &mut theirs.oauth2_refresh_token,
        &mut theirs.aws_secret_access_key,
        &mut theirs.aws_session_token,
        mine,
    );
}

fn keep_oauth2_aws(
    client_secret: &mut String,
    password: &mut String,
    access_token: &mut String,
    refresh_token: &mut String,
    secret_access_key: &mut String,
    session_token: &mut String,
    mine: &CollectionAuth,
) {
    keep(client_secret, &mine.oauth2_client_secret);
    keep(password, &mine.oauth2_password);
    keep(access_token, &mine.oauth2_access_token);
    keep(refresh_token, &mine.oauth2_refresh_token);
    keep(secret_access_key, &mine.aws_secret_access_key);
    keep(session_token, &mine.aws_session_token);
}

fn merge(theirs: &mut SavedRequest, mine: &SavedRequest) {
    let mut stripped = mine.clone();
    strip_secrets(&mut stripped);
    keep(&mut theirs.bearer_token, &mine.bearer_token);
    keep(&mut theirs.basic_pass, &mine.basic_pass);
    keep(&mut theirs.api_key_value, &mine.api_key_value);
    keep(&mut theirs.jwt_secret, &mine.jwt_secret);
    keep(&mut theirs.cookie_string, &mine.cookie_string);
    keep(&mut theirs.wsse_password, &mine.wsse_password);
    keep(&mut theirs.digest_password, &mine.digest_password);
    keep(&mut theirs.ntlm_password, &mine.ntlm_password);
    keep(&mut theirs.oauth2_client_secret, &mine.oauth2_client_secret);
    keep(&mut theirs.oauth2_password, &mine.oauth2_password);
    keep(&mut theirs.oauth2_access_token, &mine.oauth2_access_token);
    keep(&mut theirs.oauth2_refresh_token, &mine.oauth2_refresh_token);
    keep(
        &mut theirs.aws_secret_access_key,
        &mine.aws_secret_access_key,
    );
    keep(&mut theirs.aws_session_token, &mine.aws_session_token);
    keep_variable_secrets(&mut theirs.request_vars, &mine.request_vars);
    keep_rows(&mut theirs.headers, &mine.headers, &stripped.headers);
    keep_rows(&mut theirs.cookies, &mine.cookies, &stripped.cookies);
    if theirs.url == stripped.url {
        mine.url.clone_into(&mut theirs.url);
    }
    for example in &mut theirs.examples {
        let Some(local) = mine.examples.iter().find(|e| e.id == example.id) else {
            continue;
        };
        let local_stripped = stripped.examples.iter().find(|e| e.id == example.id);
        for (name, value) in &mut example.response.headers {
            let Some(local_value) = local
                .response
                .headers
                .iter()
                .find(|(other, _)| other.eq_ignore_ascii_case(name))
                .map(|(_, value)| value)
            else {
                continue;
            };
            let was_stripped = local_stripped
                .and_then(|e| {
                    e.response
                        .headers
                        .iter()
                        .find(|(other, _)| other.eq_ignore_ascii_case(name))
                        .map(|(_, value)| value)
                })
                .is_some_and(|stripped| stripped != local_value);
            if was_stripped {
                keep(value, local_value);
            }
        }
        if let Some(local_stripped) = local_stripped {
            keep_snapshot_secrets(
                &mut example.request,
                &local.request,
                &local_stripped.request,
            );
        }
    }
}

fn keep_snapshot_secrets(
    theirs: &mut SavedRequestSnapshot,
    mine: &SavedRequestSnapshot,
    stripped: &SavedRequestSnapshot,
) {
    keep(&mut theirs.bearer_token, &mine.bearer_token);
    keep(&mut theirs.basic_pass, &mine.basic_pass);
    keep(&mut theirs.api_key_value, &mine.api_key_value);
    keep(&mut theirs.jwt_secret, &mine.jwt_secret);
    keep(&mut theirs.cookie_string, &mine.cookie_string);
    keep(&mut theirs.wsse_password, &mine.wsse_password);
    keep(&mut theirs.digest_password, &mine.digest_password);
    keep(&mut theirs.ntlm_password, &mine.ntlm_password);
    keep(&mut theirs.oauth2_client_secret, &mine.oauth2_client_secret);
    keep(&mut theirs.oauth2_password, &mine.oauth2_password);
    keep(&mut theirs.oauth2_access_token, &mine.oauth2_access_token);
    keep(&mut theirs.oauth2_refresh_token, &mine.oauth2_refresh_token);
    keep(
        &mut theirs.aws_secret_access_key,
        &mine.aws_secret_access_key,
    );
    keep(&mut theirs.aws_session_token, &mine.aws_session_token);
    keep_variable_secrets(&mut theirs.request_vars, &mine.request_vars);
    keep_rows(&mut theirs.headers, &mine.headers, &stripped.headers);
    keep_rows(&mut theirs.cookies, &mine.cookies, &stripped.cookies);
    if theirs.url == stripped.url {
        mine.url.clone_into(&mut theirs.url);
    }
}

/// The local value wins, unless both are `{{variable}}` references: then
/// git's choice of variable does. A real local secret is never replaced.
fn keep(theirs: &mut String, mine: &str) {
    let reference_from_git =
        !theirs.trim().is_empty() && !is_secret_value(theirs) && !is_secret_value(mine);
    if !mine.is_empty() && !reference_from_git {
        mine.clone_into(theirs);
    }
}

/// [`keep`] for the rows whose local value stripping blanks.
fn keep_rows(theirs: &mut [KeyValue], mine: &[KeyValue], stripped: &[KeyValue]) {
    for row in theirs {
        let local = mine.iter().zip(stripped).find(|(m, _)| m.id == row.id);
        if let Some((mine, stripped)) = local
            && stripped.value != mine.value
        {
            keep(&mut row.value, &mine.value);
        }
    }
}

fn for_each_request(collection: &mut ImportedCollection, mut f: impl FnMut(&mut SavedRequest)) {
    fn walk(group: &mut ImportedGroup, f: &mut impl FnMut(&mut SavedRequest)) {
        group.requests.iter_mut().for_each(&mut *f);
        for child in &mut group.groups {
            walk(child, f);
        }
    }
    collection.requests.iter_mut().for_each(&mut f);
    for group in &mut collection.groups {
        walk(group, &mut f);
    }
}
