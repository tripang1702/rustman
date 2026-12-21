//! A collection fetched again, laid over the one here. Folders and requests
//! that match keep their ids, so open tabs stay bound to them, and what was
//! set here that the document doesn't say (secrets, auth, scripts) stays.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::domain::collection::{Collection, SavedRequest};
use crate::domain::environment::EnvVariable;
use crate::domain::group::{ImportedCollection, ImportedGroup};
use crate::domain::request::{AuthType, FormField, KeyValue};
use crate::services::vcs::{keep_local_collection_secrets, keep_local_group_secrets, keep_local_secrets};
use crate::state::source::RefreshSummary;

/// `upstream` as the new contents of `local`, which keeps its id, name and
/// creation time and takes `upstream`'s source. Requests match by id, then
/// OpenAPI `operationId`, then method and path (in the same folder first),
/// then name within the same folder; folders match by name level by level.
pub(super) fn merge(local: &ImportedCollection, mut upstream: ImportedCollection) -> (ImportedCollection, RefreshSummary) {
    let collection_id = local.collection.id.as_str();
    let reserved: HashSet<String> = upstream.all_groups().iter().map(|g| g.id.clone()).collect();
    place_groups(&mut upstream.groups, &local.groups, collection_id, true, &reserved);

    let mine = local.all_requests();
    let mut source = upstream.collection.source.take();
    let no_operations = BTreeMap::new();
    let their_ops = source.as_ref().map_or(&no_operations, |s| &s.operations);
    let my_ops = local.collection.source.as_ref().map_or(&no_operations, |s| &s.operations);
    let matched = matches(&upstream.all_requests(), &mine, their_ops, my_ops);

    let mut summary = RefreshSummary::default();
    let mut renamed = HashMap::new();
    for (theirs, found) in upstream.all_requests_mut().into_iter().zip(&matched) {
        let old_id = theirs.id.clone();
        collection_id.clone_into(&mut theirs.collection_id);
        match found {
            Some(i) => adopt(theirs, mine[*i]),
            None => summary.added.push(theirs.name.clone()),
        }
        renamed.insert(old_id, theirs.id.clone());
    }
    let kept: HashSet<usize> = matched.iter().flatten().copied().collect();
    summary.removed = (0..mine.len()).filter(|i| !kept.contains(i)).map(|i| mine[i].name.clone()).collect();

    let local_requests: Vec<SavedRequest> = mine.iter().map(|r| (*r).clone()).collect();
    keep_local_secrets(&mut upstream, &local_requests);
    keep_local_collection_secrets(&mut upstream, &local.collection);
    let local_groups: Vec<crate::domain::group::Group> = local
        .all_groups()
        .into_iter()
        .map(crate::domain::group::Group::from)
        .collect();
    keep_local_group_secrets(&mut upstream, &local_groups);
    let before: HashMap<&str, &SavedRequest> = mine.iter().map(|r| (r.id.as_str(), *r)).collect();
    summary.changed = upstream
        .all_requests()
        .into_iter()
        .zip(&matched)
        .filter(|(r, found)| found.is_some() && before.get(r.id.as_str()).is_some_and(|m| differ(m, r)))
        .map(|(r, _)| r.name.clone())
        .collect();

    if let Some(source) = &mut source {
        source.rekey_operations(&renamed);
    }
    let variables = merge_collection_variables(
        std::mem::take(&mut upstream.collection.variables),
        &local.collection.variables,
    );
    summary.collection_vars_changed = variables != local.collection.variables;
    upstream.collection = Collection {
        source,
        variables,
        ..local.collection.clone()
    };
    (upstream, summary)
}

/// Source collection variables update rows by key while rows added or
/// marked secret locally stay. Matching rows keep their local id, and a
/// locally secret value is never replaced by the source.
fn merge_collection_variables(mut theirs: Vec<EnvVariable>, mine: &[EnvVariable]) -> Vec<EnvVariable> {
    for row in &mut theirs {
        let key = row.key.trim();
        let Some(local) = mine.iter().find(|m| m.key.trim() == key) else {
            continue;
        };
        if !local.id.is_empty() {
            local.id.clone_into(&mut row.id);
        }
        if local.secret {
            row.secret = true;
            row.value.clone_from(&local.value);
        }
    }
    for local in mine {
        if !theirs.iter().any(|row| row.key.trim() == local.key.trim()) {
            theirs.push(local.clone());
        }
    }
    theirs
}

/// Gives each folder of `theirs` the id of the folder of `mine` it matches
/// (by id, then by name), and its parent's id. A folder of `mine` whose id
/// is also in the document (`reserved`) is only ever matched by that id.
fn place_groups(theirs: &mut [ImportedGroup], mine: &[ImportedGroup], parent_id: &str, parent_is_collection: bool, reserved: &HashSet<String>) {
    let mut taken = vec![false; mine.len()];
    for group in theirs {
        let found = mine.iter().position(|g| g.id == group.id).or_else(|| {
            (0..mine.len()).find(|&i| !taken[i] && !reserved.contains(&mine[i].id) && mine[i].name == group.name)
        });
        let children: &[ImportedGroup] = match found {
            Some(i) => {
                taken[i] = true;
                group.id.clone_from(&mine[i].id);
                if group.description.is_empty() {
                    group.description.clone_from(&mine[i].description);
                }
                &mine[i].groups
            }
            None => &[],
        };
        parent_id.clone_into(&mut group.parent_id);
        group.parent_is_collection = parent_is_collection;
        for request in &mut group.requests {
            request.group_id = Some(group.id.clone());
        }
        let id = group.id.clone();
        place_groups(&mut group.groups, children, &id, false, reserved);
    }
}

type Operations = BTreeMap<String, String>;

/// For each of `theirs`, the index of the request of `mine` it replaces.
/// Each rule is tried for every request before the next, looser one, and a
/// request of `mine` is replaced at most once.
fn matches(theirs: &[&SavedRequest], mine: &[&SavedRequest], their_ops: &Operations, my_ops: &Operations) -> Vec<Option<usize>> {
    fn folder(r: &SavedRequest) -> &str {
        r.group_id.as_deref().unwrap_or_default()
    }
    let rules: [fn(&SavedRequest, &Operations) -> Option<String>; 5] = [
        |r, _| Some(r.id.clone()),
        |r, ops| ops.get(&r.id).cloned(),
        |r, _| Some(format!("{}\n{}", folder(r), route(r))),
        |r, _| Some(route(r)),
        |r, _| Some(format!("{}\n{}", folder(r), r.name)),
    ];
    let mut found = vec![None; theirs.len()];
    let mut taken = vec![false; mine.len()];
    for rule in rules {
        let mut by_key: HashMap<String, Vec<usize>> = HashMap::new();
        for i in (0..mine.len()).rev().filter(|&i| !taken[i]) {
            if let Some(key) = rule(mine[i], my_ops) {
                by_key.entry(key).or_default().push(i);
            }
        }
        for (slot, request) in found.iter_mut().zip(theirs) {
            if slot.is_none()
                && let Some(i) = rule(request, their_ops).and_then(|key| by_key.get_mut(&key)?.pop())
            {
                taken[i] = true;
                *slot = Some(i);
            }
        }
    }
    found
}

/// The method and the URL's path, with what tends to differ between two
/// fetches of one document left out: the host or `{{base}}` variable, the
/// query, and the names of path parameters.
fn route(request: &SavedRequest) -> String {
    let url = request.url.trim();
    let path = if let Some((_, rest)) = url.strip_prefix("{{").and_then(|u| u.split_once("}}")) {
        rest
    } else {
        let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
        after_scheme.find('/').map_or("", |i| &after_scheme[i..])
    };
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let segments: Vec<&str> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| if s.starts_with(['{', ':']) { "{}" } else { s })
        .collect();
    format!("{} /{}", request.method.as_str(), segments.join("/"))
}

/// `theirs` with `mine`'s id, and with what `mine` holds that `theirs`
/// doesn't say: its auth when `theirs` has none, its scripts and cookies
/// when `theirs` has none, its credential headers. Rows keep the ids of the
/// rows they match, so [`keep_local_secrets`] can find them.
fn adopt(theirs: &mut SavedRequest, mine: &SavedRequest) {
    theirs.id.clone_from(&mine.id);
    if theirs.description.is_empty() {
        theirs.description.clone_from(&mine.description);
    }
    if theirs.examples.is_empty() {
        theirs.examples.clone_from(&mine.examples);
    }
    if theirs.auth_type == AuthType::None {
        adopt_auth(theirs, mine);
    }
    for (their_script, my_script) in [
        (&mut theirs.pre_request_script, &mine.pre_request_script),
        (&mut theirs.post_response_script, &mine.post_response_script),
        (&mut theirs.test_script, &mine.test_script),
    ] {
        if their_script.trim().is_empty() {
            my_script.clone_into(their_script);
        }
    }
    if theirs.cookies.is_empty() {
        theirs.cookies.clone_from(&mine.cookies);
    }
    carry_ids(&mut theirs.headers, &mine.headers);
    carry_ids(&mut theirs.params, &mine.params);
    carry_ids(&mut theirs.cookies, &mine.cookies);
    carry_ids(&mut theirs.form_data_fields, &mine.form_data_fields);
    let mut stripped = mine.clone();
    rustman_core::secrets::strip_secrets(&mut stripped);
    for (row, blanked) in mine.headers.iter().zip(&stripped.headers) {
        let credential = row.value != blanked.value;
        if credential && !theirs.headers.iter().any(|h| h.key().eq_ignore_ascii_case(row.key())) {
            theirs.headers.push(row.clone());
        }
    }
}

fn adopt_auth(theirs: &mut SavedRequest, mine: &SavedRequest) {
    theirs.auth_type = mine.auth_type.clone();
    theirs.bearer_token.clone_from(&mine.bearer_token);
    theirs.basic_user.clone_from(&mine.basic_user);
    theirs.basic_pass.clone_from(&mine.basic_pass);
    theirs.api_key_name.clone_from(&mine.api_key_name);
    theirs.api_key_value.clone_from(&mine.api_key_value);
    theirs.api_key_location = mine.api_key_location;
    theirs.cookie_string.clone_from(&mine.cookie_string);
    theirs.jwt_secret.clone_from(&mine.jwt_secret);
    theirs.jwt_subject.clone_from(&mine.jwt_subject);
    theirs.jwt_algo.clone_from(&mine.jwt_algo);
    theirs.wsse_username.clone_from(&mine.wsse_username);
    theirs.wsse_password.clone_from(&mine.wsse_password);
    theirs.digest_username.clone_from(&mine.digest_username);
    theirs.digest_password.clone_from(&mine.digest_password);
    theirs.ntlm_username.clone_from(&mine.ntlm_username);
    theirs.ntlm_password.clone_from(&mine.ntlm_password);
    theirs.ntlm_domain.clone_from(&mine.ntlm_domain);
    theirs.oauth2_grant = mine.oauth2_grant;
    theirs
        .oauth2_authorization_url
        .clone_from(&mine.oauth2_authorization_url);
    theirs
        .oauth2_access_token_url
        .clone_from(&mine.oauth2_access_token_url);
    theirs
        .oauth2_refresh_token_url
        .clone_from(&mine.oauth2_refresh_token_url);
    theirs.oauth2_client_id.clone_from(&mine.oauth2_client_id);
    theirs
        .oauth2_client_secret
        .clone_from(&mine.oauth2_client_secret);
    theirs.oauth2_scope.clone_from(&mine.oauth2_scope);
    theirs.oauth2_username.clone_from(&mine.oauth2_username);
    theirs.oauth2_password.clone_from(&mine.oauth2_password);
    theirs.oauth2_redirect_uri.clone_from(&mine.oauth2_redirect_uri);
    theirs.oauth2_token_id.clone_from(&mine.oauth2_token_id);
    theirs.oauth2_token_placement = mine.oauth2_token_placement;
    theirs.oauth2_token_prefix.clone_from(&mine.oauth2_token_prefix);
    theirs.oauth2_token_param.clone_from(&mine.oauth2_token_param);
    theirs.oauth2_auto_fetch = mine.oauth2_auto_fetch;
    theirs.oauth2_auto_refresh = mine.oauth2_auto_refresh;
    theirs
        .oauth2_access_token
        .clone_from(&mine.oauth2_access_token);
    theirs
        .oauth2_refresh_token
        .clone_from(&mine.oauth2_refresh_token);
    theirs.oauth2_expires_at = mine.oauth2_expires_at;
    theirs
        .oauth2_extra_params
        .clone_from(&mine.oauth2_extra_params);
    theirs
        .aws_access_key_id
        .clone_from(&mine.aws_access_key_id);
    theirs
        .aws_secret_access_key
        .clone_from(&mine.aws_secret_access_key);
    theirs.aws_session_token.clone_from(&mine.aws_session_token);
    theirs.aws_region.clone_from(&mine.aws_region);
    theirs.aws_service.clone_from(&mine.aws_service);
    theirs.aws_profile_name.clone_from(&mine.aws_profile_name);
}

/// A table row, matched across versions by its name.
trait Row {
    fn key(&self) -> &str;
    fn id(&self) -> &str;
    fn id_mut(&mut self) -> &mut String;
}

impl Row for KeyValue {
    fn key(&self) -> &str {
        self.key.trim()
    }
    fn id(&self) -> &str {
        &self.id
    }
    fn id_mut(&mut self) -> &mut String {
        &mut self.id
    }
}

impl Row for FormField {
    fn key(&self) -> &str {
        self.key.trim()
    }
    fn id(&self) -> &str {
        &self.id
    }
    fn id_mut(&mut self) -> &mut String {
        &mut self.id
    }
}

/// Gives each row of `theirs` the id of the first unmatched row of `mine`
/// with its name, case aside.
fn carry_ids<T: Row>(theirs: &mut [T], mine: &[T]) {
    let mut taken = vec![false; mine.len()];
    for row in theirs {
        if let Some(i) = (0..mine.len()).find(|&i| !taken[i] && mine[i].key().eq_ignore_ascii_case(row.key())) {
            taken[i] = true;
            mine[i].id().clone_into(row.id_mut());
        }
    }
}

fn differ(a: &SavedRequest, b: &SavedRequest) -> bool {
    serde_json::to_value(a).ok() != serde_json::to_value(b).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::collection::CollectionSource;
    use crate::domain::request::HttpMethod;

    fn request(id: &str, name: &str, method: HttpMethod, url: &str, group: Option<&str>) -> SavedRequest {
        let mut r = SavedRequest::new_in_group("c".into(), group.map(Into::into), name.into(), 0);
        r.id = id.into();
        r.method = method;
        r.url = url.into();
        r
    }

    fn folder(id: &str, name: &str, requests: Vec<SavedRequest>) -> ImportedGroup {
        ImportedGroup {
            description: String::new(),
            id: id.into(),
            parent_id: "c".into(),
            parent_is_collection: true,
            name: name.into(),
            sort_order: 0,
            requests,
            groups: Vec::new(),
            variables: Vec::new(),
            auth: None,
            tags: Vec::new(),
            scripts: Default::default(),
        }
    }

    fn source(operations: &[(&str, &str)]) -> CollectionSource {
        CollectionSource {
            url: "https://x.io/openapi.json".into(),
            format: "OpenAPI spec".into(),
            fetched_at: 0,
            etag: None,
            last_modified: None,
            headers: Vec::new(),
            operations: operations.iter().map(|(id, op)| ((*id).to_owned(), (*op).to_owned())).collect(),
            local_folder: None,
        }
    }

    fn collection(id: &str, requests: Vec<SavedRequest>, groups: Vec<ImportedGroup>, operations: &[(&str, &str)]) -> ImportedCollection {
        let mut collection = Collection::new(id.into());
        collection.id = id.into();
        collection.source = Some(source(operations));
        ImportedCollection { collection, requests, groups }
    }

    fn by_name<'a>(collection: &'a ImportedCollection, name: &str) -> &'a SavedRequest {
        collection.all_requests().into_iter().find(|r| r.name == name).expect(name)
    }

    #[test]
    fn matched_requests_keep_their_ids_and_the_summary_counts_the_rest() {
        let local = collection(
            "c",
            vec![
                request("a", "List pets", HttpMethod::Get, "https://x.io/pets", None),
                request("b", "Add pet", HttpMethod::Post, "https://x.io/pets", None),
                request("d", "Old", HttpMethod::Get, "https://x.io/old", None),
            ],
            vec![folder("admin", "Admin", vec![request("r", "Reset", HttpMethod::Post, "https://x.io/reset", Some("admin"))])],
            &[("a", "listPets")],
        );
        let upstream = collection(
            "fresh",
            vec![
                request("a2", "All pets", HttpMethod::Get, "https://x.io/v2/pets?limit=10", None),
                request("b2", "Add pet", HttpMethod::Post, "{{base}}/pets", None),
                request("e2", "New", HttpMethod::Get, "https://x.io/new", None),
            ],
            vec![folder("admin2", "Admin", vec![request("r2", "Reset", HttpMethod::Post, "https://x.io/reset-all", Some("admin2"))])],
            &[("a2", "listPets")],
        );

        let (merged, summary) = merge(&local, upstream);

        assert_eq!(by_name(&merged, "All pets").id, "a", "matched by operationId though its path changed");
        assert_eq!(by_name(&merged, "Add pet").id, "b", "matched by method and path");
        let reset = by_name(&merged, "Reset");
        assert_eq!((reset.id.as_str(), reset.group_id.as_deref()), ("r", Some("admin")), "matched by name in its folder");
        assert_eq!(merged.groups[0].id, "admin");
        assert_ne!(by_name(&merged, "New").id, "d");
        assert_eq!(merged.collection.id, "c");
        assert!(merged.all_requests().iter().all(|r| r.collection_id == "c"));
        assert_eq!(merged.collection.source.unwrap().operations, [("a".to_owned(), "listPets".to_owned())].into());
        assert_eq!(summary.added, ["New"]);
        assert_eq!(summary.changed, ["All pets", "Add pet", "Reset"]);
        assert_eq!(summary.removed, ["Old"]);
        assert_eq!(summary.counts(), "1 added, 3 changed, 1 removed");
    }

    /// Fresh ids for `groups` and their requests, as a new import gets.
    fn remint(groups: &mut [ImportedGroup], parent: Option<&str>) {
        for group in groups {
            group.id = uuid::Uuid::new_v4().to_string();
            if let Some(parent) = parent {
                parent.clone_into(&mut group.parent_id);
            }
            for request in &mut group.requests {
                request.id = uuid::Uuid::new_v4().to_string();
                request.group_id = Some(group.id.clone());
            }
            let id = group.id.clone();
            remint(&mut group.groups, Some(&id));
        }
    }

    #[test]
    fn the_same_document_again_changes_nothing() {
        let mut local = rustman_testkit::sample_collection();
        local.collection.source = Some(source(&[]));
        let mut upstream = local.clone();
        remint(&mut upstream.groups, None);
        for request in &mut upstream.requests {
            request.id = uuid::Uuid::new_v4().to_string();
        }

        let (merged, summary) = merge(&local, upstream);

        assert!(summary.is_empty(), "{summary:?}");
        assert_eq!(
            serde_json::to_value(&merged).unwrap(),
            serde_json::to_value(&local).unwrap(),
            "every id is the one here"
        );
    }

    #[test]
    fn collection_variables_refresh_from_the_source_while_local_ones_stay() {
        let mut local = collection("c", Vec::new(), Vec::new(), &[]);
        let mut base = EnvVariable::new("base".into(), "https://old.test".into());
        base.id = "local-base".into();
        let mut local_only = EnvVariable::new("local".into(), "keep".into());
        local_only.secret = true;
        local.collection.variables = vec![base, local_only];
        let mut upstream = collection("fresh", Vec::new(), Vec::new(), &[]);
        upstream.collection.variables = vec![
            EnvVariable::new("base".into(), "https://new.test".into()),
            EnvVariable::new("added".into(), "new".into()),
        ];

        let (merged, summary) = merge(&local, upstream);

        let vars = &merged.collection.variables;
        assert_eq!(vars.len(), 3);
        assert_eq!(vars[0].id, "local-base", "matching rows keep their id");
        assert_eq!((vars[0].key.as_str(), vars[0].value.as_str()), ("base", "https://new.test"));
        assert_eq!((vars[1].key.as_str(), vars[1].value.as_str()), ("added", "new"));
        assert_eq!((vars[2].key.as_str(), vars[2].value.as_str()), ("local", "keep"));
        assert!(vars[2].secret, "locally secret metadata stays");
        assert!(summary.collection_vars_changed);
        assert!(!summary.is_empty());
    }

    #[test]
    fn secrets_set_here_are_never_overwritten() {
        let mut mine = request("a", "Me", HttpMethod::Get, "https://x.io/me", None);
        mine.auth_type = AuthType::Bearer;
        mine.bearer_token = "s3cret".into();
        mine.headers = vec![rustman_testkit::kv("h1", "Authorization", "Bearer abc", true), rustman_testkit::kv("h2", "X-Api-Key", "k3y", true)];
        mine.pre_request_script = "set_env(\"a\", \"b\")".into();
        mine.post_response_script = "print(\"after\")".into();
        let mut also_mine = request("b", "Keys", HttpMethod::Get, "https://x.io/keys", None);
        also_mine.auth_type = AuthType::Bearer;
        also_mine.bearer_token = "real-token".into();
        let local = collection("c", vec![mine, also_mine], Vec::new(), &[]);

        let mut theirs = request("a2", "Me", HttpMethod::Get, "https://x.io/me", None);
        theirs.headers = vec![rustman_testkit::kv("t1", "x-api-key", "", true), rustman_testkit::kv("t2", "X-Trace", "1", true)];
        let mut also_theirs = request("b2", "Keys", HttpMethod::Get, "https://x.io/keys", None);
        also_theirs.auth_type = AuthType::Bearer;
        also_theirs.bearer_token = "from-the-document".into();
        let upstream = collection("fresh", vec![theirs, also_theirs], Vec::new(), &[]);

        let (merged, _) = merge(&local, upstream);

        let me = by_name(&merged, "Me");
        assert_eq!((&me.auth_type, me.bearer_token.as_str()), (&AuthType::Bearer, "s3cret"), "auth the document lacks stays");
        assert_eq!(me.pre_request_script, "set_env(\"a\", \"b\")");
        assert_eq!(me.post_response_script, "print(\"after\")");
        let headers: Vec<(&str, &str, &str)> = me.headers.iter().map(|h| (h.id.as_str(), h.key.as_str(), h.value.as_str())).collect();
        assert_eq!(headers, [("h2", "x-api-key", "k3y"), ("t2", "X-Trace", "1"), ("h1", "Authorization", "Bearer abc")]);
        assert_eq!(by_name(&merged, "Keys").bearer_token, "real-token");
    }

    #[test]
    fn imported_auth_never_overwrites_oauth2_and_aws_fields() {
        use crate::domain::request::{OAuth2Grant, TokenPlacement};
        let mut mine = request("a", "OAuth", HttpMethod::Get, "https://x.io/oauth", None);
        mine.auth_type = AuthType::OAuth2;
        mine.oauth2_grant = OAuth2Grant::Password;
        mine.oauth2_authorization_url = "https://auth.test/authorize".into();
        mine.oauth2_access_token_url = "https://auth.test/token".into();
        mine.oauth2_refresh_token_url = "https://auth.test/refresh".into();
        mine.oauth2_client_id = "local-id".into();
        mine.oauth2_client_secret = "local-secret".into();
        mine.oauth2_scope = "read".into();
        mine.oauth2_username = "alice".into();
        mine.oauth2_password = "password".into();
        mine.oauth2_redirect_uri = "https://app.test/cb".into();
        mine.oauth2_token_id = "storefront".into();
        mine.oauth2_token_placement = TokenPlacement::Url;
        mine.oauth2_token_prefix = "Token".into();
        mine.oauth2_token_param = "token".into();
        mine.oauth2_auto_fetch = true;
        mine.oauth2_auto_refresh = true;
        mine.oauth2_access_token = "access".into();
        mine.oauth2_refresh_token = "refresh".into();
        mine.oauth2_expires_at = 42;
        mine.oauth2_extra_params =
            vec![rustman_testkit::kv("e1", "audience", "storefront", true)];
        mine.aws_access_key_id = "AKIAEXAMPLE".into();
        mine.aws_secret_access_key = "aws-secret".into();
        mine.aws_session_token = "aws-session".into();
        mine.aws_region = "us-east-1".into();
        mine.aws_service = "execute-api".into();
        mine.aws_profile_name = "dev".into();
        let local = collection("c", vec![mine], Vec::new(), &[]);
        let upstream = collection(
            "fresh",
            vec![request("a2", "OAuth", HttpMethod::Get, "https://x.io/oauth", None)],
            Vec::new(),
            &[],
        );

        let (merged, _) = merge(&local, upstream);
        let merged = by_name(&merged, "OAuth");
        assert_eq!(merged.auth_type, AuthType::OAuth2);
        assert_eq!(merged.oauth2_grant, OAuth2Grant::Password);
        assert_eq!(merged.oauth2_authorization_url, "https://auth.test/authorize");
        assert_eq!(merged.oauth2_access_token_url, "https://auth.test/token");
        assert_eq!(merged.oauth2_refresh_token_url, "https://auth.test/refresh");
        assert_eq!(merged.oauth2_client_id, "local-id");
        assert_eq!(merged.oauth2_client_secret, "local-secret");
        assert_eq!(merged.oauth2_scope, "read");
        assert_eq!(merged.oauth2_username, "alice");
        assert_eq!(merged.oauth2_password, "password");
        assert_eq!(merged.oauth2_redirect_uri, "https://app.test/cb");
        assert_eq!(merged.oauth2_token_id, "storefront");
        assert_eq!(merged.oauth2_token_placement, TokenPlacement::Url);
        assert_eq!(merged.oauth2_token_prefix, "Token");
        assert_eq!(merged.oauth2_token_param, "token");
        assert!(merged.oauth2_auto_fetch && merged.oauth2_auto_refresh);
        assert_eq!(merged.oauth2_access_token, "access");
        assert_eq!(merged.oauth2_refresh_token, "refresh");
        assert_eq!(merged.oauth2_expires_at, 42);
        assert_eq!(merged.oauth2_extra_params.len(), 1);
        assert_eq!(merged.oauth2_extra_params[0].value, "storefront");
        assert_eq!(merged.aws_access_key_id, "AKIAEXAMPLE");
        assert_eq!(merged.aws_secret_access_key, "aws-secret");
        assert_eq!(merged.aws_session_token, "aws-session");
        assert_eq!(merged.aws_region, "us-east-1");
        assert_eq!(merged.aws_service, "execute-api");
        assert_eq!(merged.aws_profile_name, "dev");
    }

    #[test]
    fn a_refresh_keeps_local_descriptions_and_examples_the_document_lacks() {
        use crate::domain::collection::{ExampleResponse, ResponseExample, SavedRequestSnapshot};

        let mut mine = request("a", "List pets", HttpMethod::Get, "https://x.io/pets", None);
        mine.description = "Local description".into();
        mine.examples.push(ResponseExample::new(
            "Happy path".into(),
            SavedRequestSnapshot::from(&mine),
            ExampleResponse {
                status: 200,
                status_text: "OK".into(),
                body: "[]".into(),
                size: 2,
                ..ExampleResponse::default()
            },
        ));
        let mut also_mine = request("b", "Add pet", HttpMethod::Post, "https://x.io/pets", None);
        also_mine.description = "Old description".into();
        let mut local_folder = folder("admin", "Admin", Vec::new());
        local_folder.description = "Local folder description".into();
        let mut described_folder = folder("billing", "Billing", Vec::new());
        described_folder.description = "Old folder description".into();
        let local = collection("c", vec![mine, also_mine], vec![local_folder, described_folder], &[]);

        let mut also_theirs = request("b2", "Add pet", HttpMethod::Post, "https://x.io/pets", None);
        also_theirs.description = "New description".into();
        let mut described_theirs = folder("billing2", "Billing", Vec::new());
        described_theirs.description = "New folder description".into();
        let upstream = collection(
            "fresh",
            vec![
                request("a2", "List pets", HttpMethod::Get, "https://x.io/pets", None),
                also_theirs,
            ],
            vec![folder("admin2", "Admin", Vec::new()), described_theirs],
            &[],
        );

        let (merged, _) = merge(&local, upstream);

        let list = by_name(&merged, "List pets");
        assert_eq!(list.description, "Local description");
        assert_eq!(list.examples.len(), 1);
        assert_eq!(list.examples[0].name, "Happy path");
        assert_eq!(by_name(&merged, "Add pet").description, "New description");
        let description = |name: &str| {
            merged
                .groups
                .iter()
                .find(|g| g.name == name)
                .map(|g| g.description.as_str())
        };
        assert_eq!(description("Admin"), Some("Local folder description"));
        assert_eq!(description("Billing"), Some("New folder description"));
    }

    #[test]
    fn routes_ignore_the_host_the_query_and_parameter_names() {
        let at = |url: &str| route(&request("x", "x", HttpMethod::Get, url, None));
        assert_eq!(at("{{baseUrl}}/pets/{petId}?x=1"), "GET /pets/{}");
        assert_eq!(at("https://api.x.io/pets/:id#top"), "GET /pets/{}");
        assert_eq!(at("api.x.io/pets/{{id}}/"), "GET /pets/{}");
        assert_eq!(at("https://api.x.io"), "GET /");
    }
}
