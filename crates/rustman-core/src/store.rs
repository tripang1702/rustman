//! What the app and the CLI need from storage, whatever backs it.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::domain::collection::{Collection, CollectionAuth, CollectionSettings, SavedRequest};
use crate::domain::environment::{AppEnvironment, EnvVariable};
use crate::domain::group::Group;
use crate::domain::history::HistoryEntry;
use crate::domain::model::Scripts;

/// Everything a workspace holds.
#[derive(Debug, Clone, Default)]
pub struct Workspace {
    /// By manual order; new collections append.
    pub collections: Vec<Collection>,
    /// By manual order.
    pub groups: Vec<Group>,
    /// By manual order within each parent.
    pub requests: Vec<SavedRequest>,
    /// By name.
    pub environments: Vec<AppEnvironment>,
    /// Workspace-wide variables that apply to every request.
    pub global_variables: BTreeMap<String, String>,
}

/// One write to a workspace.
#[derive(Debug, Clone)]
pub enum Change {
    /// Adds a collection, or renames the one with its id and sets its
    /// source.
    PutCollection(Collection),
    /// Replaces a collection's variables.
    SetCollectionVariables {
        id: String,
        variables: Vec<EnvVariable>,
    },
    /// Replaces a collection's settings, or clears them with `None`.
    SetCollectionSettings {
        id: String,
        settings: Option<Box<CollectionSettings>>,
    },
    /// Replaces a collection's runner tags.
    SetCollectionTags {
        id: String,
        tags: Vec<String>,
    },
    RenameCollection {
        id: String,
        name: String,
    },
    /// Sets the manual order of the top-level collections to `ids`, first
    /// to last.
    ReorderCollections {
        ids: Vec<String>,
    },
    /// Deletes a collection with every group and request in it.
    DeleteCollection {
        id: String,
    },
    /// Adds a group; its id must be new.
    AddGroup(Box<Group>),
    /// Replaces a folder's variables.
    SetGroupVariables {
        id: String,
        variables: Vec<EnvVariable>,
    },
    /// Replaces a folder's inherited auth, or clears it with `None`.
    SetGroupAuth {
        id: String,
        auth: Option<Box<CollectionAuth>>,
    },
    /// Replaces a folder's inherited runner tags.
    SetGroupTags {
        id: String,
        tags: Vec<String>,
    },
    /// Replaces a folder's pre-request, post-response and test scripts.
    SetGroupScripts {
        id: String,
        scripts: Scripts,
    },
    RenameGroup {
        id: String,
        name: String,
    },
    /// Moves a group under a new parent, at a new position.
    PlaceGroup {
        id: String,
        parent_id: String,
        parent_is_collection: bool,
        sort_order: i64,
    },
    /// Deletes a group with every group and request under it.
    DeleteGroup {
        id: String,
    },
    /// Adds a request, or replaces the one with its id.
    PutRequest(Box<SavedRequest>),
    /// Renames a request without rewriting the rest of it.
    RenameRequest {
        id: String,
        name: String,
    },
    DeleteRequest {
        id: String,
    },
    /// Deletes every request in a collection, keeping the collection.
    DeleteRequestsIn {
        collection_id: String,
    },
    /// Adds an environment or replaces the one with its id. Saving an
    /// active one deactivates the rest.
    PutEnvironment(AppEnvironment),
    /// Makes one environment the only active one, or none.
    ActivateEnvironment {
        id: Option<String>,
    },
    DeleteEnvironment {
        id: String,
    },
    /// Replaces the whole set of workspace-wide variables.
    SetGlobalVariables(BTreeMap<String, String>),
}

/// Why a read or write failed, worded for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError(String);

impl StoreError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for StoreError {}

pub trait WorkspaceStore {
    fn load_workspace(&self) -> Result<Workspace, StoreError>;

    /// Applies `changes` in order, all of them or, when one fails, none.
    fn apply(&mut self, changes: &[Change]) -> Result<(), StoreError>;
}

pub trait HistoryStore {
    /// At most `limit` entries, newest first.
    fn recent_history(&self, limit: usize) -> Result<Vec<HistoryEntry>, StoreError>;

    /// Records `entry`. The store may drop its oldest entries to make room,
    /// and leave out request content too large to keep.
    fn append_history(&mut self, entry: HistoryEntry) -> Result<(), StoreError>;

    fn clear_history(&mut self) -> Result<(), StoreError>;
}

pub trait SessionStore {
    /// Replaces the saved session.
    fn save_session<S: Serialize + ?Sized>(&mut self, session: &S) -> Result<(), StoreError>;

    /// The saved session, or `None` before the first save.
    fn load_session<S: DeserializeOwned>(&self) -> Result<Option<S>, StoreError>;
}
