//! Collection, folder and workspace variables dialogs.

use std::collections::BTreeMap;

use rustman_core::store::Change;

use crate::app::AppState;
use crate::domain::environment::EnvVariable;
use crate::message::{SidebarMsg, VariablesDialogMsg, VariablesTarget};
use crate::state::sidebar::VariablesDialog;

pub(super) fn handle(state: &mut AppState, msg: SidebarMsg) {
    match msg {
        SidebarMsg::VariablesOpened(target) => open(state, target),
        SidebarMsg::VariablesDialog(msg) => dialog(state, msg),
        _ => {}
    }
}

fn open(state: &mut AppState, target: VariablesTarget) {
    state.sidebar.context_menu = None;
    state.chrome.open_menu = None;
    if let VariablesTarget::Collection(id) = &target {
        if crate::app::update::collection::open_collection(
            state,
            id,
            Some(crate::state::collection_page::CollectionTab::Vars),
        ) {
            return;
        }
    }
    let rows = match &target {
        VariablesTarget::Collection(id) => state
            .collections
            .iter()
            .find(|c| &c.id == id)
            .map(|c| with_ids(c.variables.clone())),
        VariablesTarget::Folder(id) => state
            .groups
            .iter()
            .find(|g| &g.id == id)
            .map(|g| with_ids(g.variables.clone())),
        VariablesTarget::Global => Some(
            state
                .global_variables
                .iter()
                .map(|(key, value)| EnvVariable::new(key.clone(), value.clone()))
                .collect(),
        ),
    };
    if let Some(rows) = rows {
        state.sidebar.variables_dialog = Some(VariablesDialog { target, rows });
    }
}

fn with_ids(rows: Vec<EnvVariable>) -> Vec<EnvVariable> {
    rows.into_iter()
        .map(|mut row| {
            if row.id.is_empty() {
                row.id = uuid::Uuid::new_v4().to_string();
            }
            row
        })
        .collect()
}

fn dialog(state: &mut AppState, msg: VariablesDialogMsg) {
    let Some(dialog) = state.sidebar.variables_dialog.as_mut() else { return };
    let target = dialog.target.clone();
    match msg {
        VariablesDialogMsg::Added => dialog.rows.push(EnvVariable::new(String::new(), String::new())),
        VariablesDialogMsg::Removed(id) => dialog.rows.retain(|r| r.id != id),
        VariablesDialogMsg::Toggled(id) => {
            if let Some(row) = dialog.rows.iter_mut().find(|r| r.id == id) {
                row.enabled = !row.enabled;
            }
        }
        VariablesDialogMsg::KeyChanged(id, key) => {
            if let Some(row) = dialog.rows.iter_mut().find(|r| r.id == id) {
                row.key = key;
            }
        }
        VariablesDialogMsg::ValueChanged(id, value) => {
            if let Some(row) = dialog.rows.iter_mut().find(|r| r.id == id) {
                row.value = value;
            }
        }
        VariablesDialogMsg::KindChanged(id, kind) => {
            if let Some(row) = dialog.rows.iter_mut().find(|r| r.id == id) {
                row.kind = kind;
            }
        }
        VariablesDialogMsg::SecretToggled(id) => {
            if let Some(row) = dialog.rows.iter_mut().find(|r| r.id == id) {
                row.secret = !row.secret;
            }
        }
        VariablesDialogMsg::DescriptionChanged(id, description) => {
            if let Some(row) = dialog.rows.iter_mut().find(|r| r.id == id) {
                row.description = description;
            }
        }
        VariablesDialogMsg::Closed => {
            state.sidebar.variables_dialog = None;
            return;
        }
    }
    persist(state, &target);
}

fn clean(rows: Vec<EnvVariable>) -> Vec<EnvVariable> {
    rows.into_iter()
        .filter(|r| !r.key.trim().is_empty())
        .map(|mut row| {
            row.key = row.key.trim().to_owned();
            if row.id.is_empty() {
                row.id = uuid::Uuid::new_v4().to_string();
            }
            row
        })
        .collect()
}

fn persist(state: &mut AppState, target: &VariablesTarget) {
    let Some(dialog) = &state.sidebar.variables_dialog else { return };
    let rows = dialog.rows.clone();
    match target {
        VariablesTarget::Collection(id) => {
            let variables = clean(rows);
            if let Some(collection) = state.collections.iter_mut().find(|c| &c.id == id) {
                collection.variables = variables.clone();
                state.write(vec![Change::SetCollectionVariables {
                    id: id.clone(),
                    variables,
                }]);
            }
        }
        VariablesTarget::Folder(id) => {
            let variables = clean(rows);
            if let Some(group) = state.groups.iter_mut().find(|g| &g.id == id) {
                group.variables = variables.clone();
                state.write(vec![Change::SetGroupVariables {
                    id: id.clone(),
                    variables,
                }]);
            }
        }
        VariablesTarget::Global => {
            let mut map = BTreeMap::new();
            for row in rows {
                let key = row.key.trim();
                if key.is_empty() || map.contains_key(key) {
                    continue;
                }
                map.insert(key.to_owned(), row.value);
            }
            state.global_variables = map.clone();
            state.write(vec![Change::SetGlobalVariables(map)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Message;

    fn send(state: &mut AppState, msg: SidebarMsg) {
        let _ = crate::app::update::update(state, Message::Sidebar(msg));
    }

    #[test]
    fn collection_variables_open_the_collection_page_and_persist_on_save() {
        use crate::message::{CollectionMsg, Message as UiMessage};
        use crate::state::collection_page::{CollectionTab, CollectionVarsPart};
        let dir = crate::test_support::TempDir::new("collection-vars");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let collection = crate::domain::collection::Collection::new("API".into());
        let id = collection.id.clone();
        state.write(vec![Change::PutCollection(collection.clone())]);
        state.collections.push(collection);
        send(&mut state, SidebarMsg::VariablesOpened(VariablesTarget::Collection(id.clone())));
        let page = state.collection_page.as_ref().expect("collection page opens");
        assert_eq!(page.collection_id, id);
        assert_eq!(page.tab, CollectionTab::Vars);
        assert!(state.sidebar.variables_dialog.is_none());
        let send_collection = |state: &mut AppState, msg: CollectionMsg| {
            let _ = crate::app::update::update(state, UiMessage::Collection(msg));
        };
        send_collection(&mut state, CollectionMsg::VarAdded(CollectionVarsPart::PreRequest));
        let row_id = state.collection_page.as_ref().unwrap().variables[0].id.clone();
        send_collection(
            &mut state,
            CollectionMsg::VarKeyChanged(CollectionVarsPart::PreRequest, row_id.clone(), "base".into()),
        );
        send_collection(
            &mut state,
            CollectionMsg::VarValueChanged(CollectionVarsPart::PreRequest, row_id, "https://x".into()),
        );
        assert_eq!(state.collections[0].variables.len(), 0, "nothing saved yet");
        send_collection(&mut state, CollectionMsg::Saved);
        assert_eq!(state.collections[0].variables[0].key, "base");
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(reloaded.collections[0].variables[0].value, "https://x");
    }

    #[test]
    fn folder_variables_and_globals_persist() {
        use crate::domain::group::Group;
        let dir = crate::test_support::TempDir::new("folder-global-vars");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let collection = crate::domain::collection::Collection::new("API".into());
        state.write(vec![Change::PutCollection(collection.clone())]);
        state.collections.push(collection);
        let group = Group::new(state.collections[0].id.clone(), true, "Auth".into(), 0);
        let gid = group.id.clone();
        state.write(vec![Change::AddGroup(Box::new(group.clone()))]);
        state.groups.push(group);
        send(&mut state, SidebarMsg::VariablesOpened(VariablesTarget::Folder(gid)));
        send(&mut state, SidebarMsg::VariablesDialog(VariablesDialogMsg::Added));
        let row_id = state.sidebar.variables_dialog.as_ref().unwrap().rows[0].id.clone();
        send(&mut state, SidebarMsg::VariablesDialog(VariablesDialogMsg::KeyChanged(row_id.clone(), "token".into())));
        send(&mut state, SidebarMsg::VariablesDialog(VariablesDialogMsg::ValueChanged(row_id, "abc".into())));
        send(&mut state, SidebarMsg::VariablesDialog(VariablesDialogMsg::Closed));
        assert_eq!(state.groups[0].variables[0].key, "token");

        send(&mut state, SidebarMsg::VariablesOpened(VariablesTarget::Global));
        send(&mut state, SidebarMsg::VariablesDialog(VariablesDialogMsg::Added));
        let row_id = state.sidebar.variables_dialog.as_ref().unwrap().rows[0].id.clone();
        send(&mut state, SidebarMsg::VariablesDialog(VariablesDialogMsg::KeyChanged(row_id.clone(), "env".into())));
        send(&mut state, SidebarMsg::VariablesDialog(VariablesDialogMsg::ValueChanged(row_id, "prod".into())));
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(reloaded.groups[0].variables[0].value, "abc");
        assert_eq!(reloaded.global_variables.get("env").map(String::as_str), Some("prod"));
    }
}
