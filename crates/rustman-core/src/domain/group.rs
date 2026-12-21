use serde::{Deserialize, Serialize};

use super::collection::{Collection, CollectionAuth, SavedRequest};
use super::environment::EnvVariable;
use super::model::{AuthSettings, Scripts};

/// A folder inside a collection. Groups nest to any depth.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    /// The enclosing collection's id, or the parent group's id when nested.
    pub parent_id: String,
    /// Which kind of id `parent_id` is: both are UUIDs, so it can't be told
    /// from the id alone.
    pub parent_is_collection: bool,
    pub name: String,
    /// What the folder is for; shown in the docs generator.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Manual order among siblings; lower sorts first.
    pub sort_order: i64,
    /// Variables that apply to requests in this folder and below.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<EnvVariable>,
    /// Auth requests in this folder inherit when they choose `Inherit`;
    /// `None` defers to the parent folder, then the collection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<CollectionAuth>,
    /// Tags inherited by requests in this folder and below.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Folder-level pre-request, post-response and test scripts.
    #[serde(default, skip_serializing_if = "Scripts::is_empty")]
    pub scripts: Scripts,
}

impl Group {
    /// A new group under `parent_id` with a fresh id.
    pub fn new(
        parent_id: String,
        parent_is_collection: bool,
        name: String,
        sort_order: i64,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            parent_id,
            parent_is_collection,
            name,
            description: String::new(),
            sort_order,
            variables: Vec::new(),
            auth: None,
            tags: Vec::new(),
            scripts: Scripts::default(),
        }
    }
}

/// The auth settings of every folder on the chain from `group_id` up to the
/// collection, nearest first — the `folders` argument of
/// [`crate::domain::model::resolve_auth_settings`].
pub fn folder_auth_chain(groups: &[Group], group_id: Option<&str>) -> Vec<AuthSettings> {
    let mut out = Vec::new();
    let mut current = group_id;
    for _ in 0..=groups.len() {
        let Some(id) = current else { break };
        let Some(group) = groups.iter().find(|g| g.id == id) else {
            break;
        };
        if let Some(auth) = &group.auth {
            out.push(auth.to_auth_settings());
        }
        if group.parent_is_collection {
            break;
        }
        current = Some(group.parent_id.as_str());
    }
    out
}

/// A group together with everything nested inside it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedGroup {
    pub id: String,
    pub parent_id: String,
    pub parent_is_collection: bool,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub sort_order: i64,
    pub requests: Vec<SavedRequest>,
    pub groups: Vec<ImportedGroup>,
    /// Variables that apply to requests in this folder and below.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variables: Vec<EnvVariable>,
    /// Auth requests in this folder inherit when they choose `Inherit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<CollectionAuth>,
    /// Tags inherited by requests in this folder and below.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Folder-level pre-request, post-response and test scripts.
    #[serde(default, skip_serializing_if = "Scripts::is_empty")]
    pub scripts: Scripts,
}

impl From<&ImportedGroup> for Group {
    /// The group alone, without its contents.
    fn from(g: &ImportedGroup) -> Self {
        Self {
            id: g.id.clone(),
            parent_id: g.parent_id.clone(),
            parent_is_collection: g.parent_is_collection,
            name: g.name.clone(),
            description: g.description.clone(),
            sort_order: g.sort_order,
            variables: g.variables.clone(),
            auth: g.auth.clone(),
            tags: g.tags.clone(),
            scripts: g.scripts.clone(),
        }
    }
}

/// A collection together with its whole tree, as imported, exported or
/// synced through git.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedCollection {
    pub collection: Collection,
    pub requests: Vec<SavedRequest>,
    pub groups: Vec<ImportedGroup>,
}

impl ImportedCollection {
    /// `collection` as a tree, from flat `groups` (of any collection) and the
    /// collection's own `requests`, each level in manual order.
    pub fn from_parts(collection: Collection, groups: &[Group], requests: &[SavedRequest]) -> Self {
        Self {
            requests: direct_requests(requests, &collection.id, true),
            groups: subtree(groups, requests, &collection.id, true),
            collection,
        }
    }

    /// Every group in this collection, depth-first (parents before children).
    pub fn all_groups(&self) -> Vec<&ImportedGroup> {
        fn walk<'a>(g: &'a ImportedGroup, out: &mut Vec<&'a ImportedGroup>) {
            out.push(g);
            for child in &g.groups {
                walk(child, out);
            }
        }
        let mut out = Vec::new();
        for g in &self.groups {
            walk(g, &mut out);
        }
        out
    }

    /// The auth settings of every folder on the chain from the request's
    /// folder up to the collection, nearest first.
    pub fn folder_auth_chain(&self, request: &SavedRequest) -> Vec<AuthSettings> {
        let groups: Vec<Group> = self.all_groups().into_iter().map(Group::from).collect();
        folder_auth_chain(&groups, request.group_id.as_deref())
    }

    /// Every request in this collection, depth-first.
    pub fn all_requests(&self) -> Vec<&SavedRequest> {
        fn walk<'a>(g: &'a ImportedGroup, out: &mut Vec<&'a SavedRequest>) {
            out.extend(&g.requests);
            for child in &g.groups {
                walk(child, out);
            }
        }
        let mut out: Vec<&SavedRequest> = self.requests.iter().collect();
        for g in &self.groups {
            walk(g, &mut out);
        }
        out
    }

    /// [`Self::all_requests`], mutably, in the same order.
    pub fn all_requests_mut(&mut self) -> Vec<&mut SavedRequest> {
        fn walk<'a>(g: &'a mut ImportedGroup, out: &mut Vec<&'a mut SavedRequest>) {
            out.extend(&mut g.requests);
            for child in &mut g.groups {
                walk(child, out);
            }
        }
        let mut out: Vec<&mut SavedRequest> = self.requests.iter_mut().collect();
        for g in &mut self.groups {
            walk(g, &mut out);
        }
        out
    }
}

/// The groups directly under a parent, each with its own subtree.
fn subtree(
    groups: &[Group],
    requests: &[SavedRequest],
    parent_id: &str,
    parent_is_collection: bool,
) -> Vec<ImportedGroup> {
    let mut children: Vec<&Group> = groups
        .iter()
        .filter(|g| g.parent_id == parent_id && g.parent_is_collection == parent_is_collection)
        .collect();
    children.sort_by_key(|g| g.sort_order);
    children
        .into_iter()
        .map(|g| ImportedGroup {
            id: g.id.clone(),
            parent_id: g.parent_id.clone(),
            parent_is_collection: g.parent_is_collection,
            name: g.name.clone(),
            description: g.description.clone(),
            sort_order: g.sort_order,
            requests: direct_requests(requests, &g.id, false),
            groups: subtree(groups, requests, &g.id, false),
            variables: g.variables.clone(),
            auth: g.auth.clone(),
            tags: g.tags.clone(),
            scripts: g.scripts.clone(),
        })
        .collect()
}

fn direct_requests(
    requests: &[SavedRequest],
    parent_id: &str,
    parent_is_collection: bool,
) -> Vec<SavedRequest> {
    let mut out: Vec<&SavedRequest> = requests
        .iter()
        .filter(|r| match &r.group_id {
            None => parent_is_collection,
            Some(group) => !parent_is_collection && group == parent_id,
        })
        .collect();
    out.sort_by_key(|r| r.sort_order);
    out.into_iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(id: &str, parent: &str, parent_is_collection: bool, order: i64) -> Group {
        Group {
            id: id.into(),
            parent_id: parent.into(),
            parent_is_collection,
            name: id.into(),
            description: String::new(),
            sort_order: order,
            variables: Vec::new(),
            auth: None,
            tags: Vec::new(),
            scripts: Scripts::default(),
        }
    }

    fn request(id: &str, group: Option<&str>, order: i64) -> SavedRequest {
        let mut request = SavedRequest::new_in("c".into(), id.into());
        request.id = id.into();
        request.group_id = group.map(Into::into);
        request.sort_order = order;
        request
    }

    #[test]
    fn folder_auth_chain_is_nearest_first() {
        let mut inner = group("inner", "outer", false, 0);
        inner.auth = Some(crate::domain::collection::CollectionAuth {
            auth_type: crate::domain::request::AuthType::Bearer,
            bearer_token: "inner".into(),
            ..Default::default()
        });
        let mut outer = group("outer", "c", true, 0);
        outer.auth = Some(crate::domain::collection::CollectionAuth {
            auth_type: crate::domain::request::AuthType::Bearer,
            bearer_token: "outer".into(),
            ..Default::default()
        });
        let groups = [inner, outer];
        let chain = folder_auth_chain(&groups, Some("inner"));
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].bearer.token, "inner");
        assert_eq!(chain[1].bearer.token, "outer");
        assert!(folder_auth_chain(&groups, None).is_empty());
    }

    #[test]
    fn a_tree_is_built_from_flat_parts_in_manual_order() {
        let groups = [
            group("b", "c", true, 2),
            group("a", "c", true, 1),
            group("a1", "a", false, 0),
            group("elsewhere", "other", true, 0),
        ];
        let requests = [
            request("r2", None, 2),
            request("r1", None, 1),
            request("in-a1", Some("a1"), 0),
            request("in-b", Some("b"), 0),
        ];

        let collection = Collection {
            id: "c".into(),
            name: "c".into(),
            description: String::new(),
            created_at: 0,
            source: None,
            variables: Vec::new(),
            settings: None,
            tags: Vec::new(),
        };
        let tree = ImportedCollection::from_parts(collection, &groups, &requests);

        let top: Vec<_> = tree.groups.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(top, ["a", "b"]);
        assert_eq!(tree.groups[0].groups[0].requests[0].id, "in-a1");
        let order: Vec<_> = tree.all_requests().iter().map(|r| r.id.as_str()).collect();
        assert_eq!(order, ["r1", "r2", "in-a1", "in-b"]);
        let mut tree = tree;
        let order_mut: Vec<_> = tree
            .all_requests_mut()
            .into_iter()
            .map(|r| r.id.clone())
            .collect();
        assert_eq!(order_mut, ["r1", "r2", "in-a1", "in-b"]);
    }
}
