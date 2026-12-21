use rustman_core::store::Change;

use crate::app::AppState;
use crate::domain::environment::AppEnvironment;
use crate::message::SidebarMsg;
use crate::state::sidebar::variable_rows;

pub(super) fn handle(state: &mut AppState, msg: SidebarMsg) {
    match msg {
        SidebarMsg::EnvironmentCreated => {
            let env = AppEnvironment {
                id: uuid::Uuid::new_v4().to_string(),
                name: format!("Environment {}", state.environments.len() + 1),
                variables: Vec::new(),
                is_active: state.environments.is_empty(),
                color: None,
                parent_id: None,
            };
            save(state, &env);
            state.environments.push(env);
        }
        SidebarMsg::EnvironmentSelected(id) => {
            for env in &mut state.environments {
                env.is_active = env.id == id;
            }
            let active = (!id.is_empty()).then_some(id);
            state.write(vec![Change::ActivateEnvironment { id: active }]);
        }
        SidebarMsg::EnvironmentToggleEdit(id) => toggle_edit(state, id),
        SidebarMsg::EnvironmentVarAdded(env_id)
            if state.sidebar.env_editing.as_deref() == Some(&env_id) =>
        {
            state
                .sidebar
                .env_edit_rows
                .push(crate::domain::environment::EnvVariable::new(String::new(), String::new()));
        }
        SidebarMsg::EnvironmentVarKeyChanged(env_id, row, key) => edit_row(state, &env_id, &row, |r| r.key = key),
        SidebarMsg::EnvironmentVarValueChanged(env_id, row, value) => edit_row(state, &env_id, &row, |r| r.value = value),
        SidebarMsg::EnvironmentVarToggled(env_id, row) => edit_row(state, &env_id, &row, |r| r.enabled = !r.enabled),
        SidebarMsg::EnvironmentVarKindChanged(env_id, row, kind) => edit_row(state, &env_id, &row, |r| r.kind = kind),
        SidebarMsg::EnvironmentVarSecretToggled(env_id, row) => edit_row(state, &env_id, &row, |r| r.secret = !r.secret),
        SidebarMsg::EnvironmentVarDescriptionChanged(env_id, row, description) => {
            edit_row(state, &env_id, &row, |r| r.description = description)
        }
        SidebarMsg::EnvironmentVarRemoved(env_id, row) => remove_row(state, &env_id, &row),
        SidebarMsg::EnvironmentColorChanged(env_id, color) => {
            if let Some(env) = state.environments.iter_mut().find(|e| e.id == env_id) {
                env.color = color;
                let env = env.clone();
                save(state, &env);
            }
        }
        SidebarMsg::EnvironmentParentChanged(env_id, parent) => {
            let valid = match parent.as_deref() {
                None => true,
                Some("") => false,
                Some(id) if id == env_id => false,
                Some(id) => state.environments.iter().find(|e| e.id == id).is_some_and(|candidate| {
                    !candidate.chain(&state.environments).iter().any(|e| e.id == env_id)
                }),
            };
            if valid
                && let Some(env) = state.environments.iter_mut().find(|e| e.id == env_id)
            {
                env.parent_id = parent.filter(|p| !p.is_empty());
                let env = env.clone();
                save(state, &env);
            }
        }
        _ => {}
    }
}

fn toggle_edit(state: &mut AppState, id: String) {
    if state.sidebar.env_editing.as_deref() == Some(&id) {
        state.sidebar.env_editing = None;
        state.sidebar.env_edit_rows.clear();
        return;
    }
    let rows = state
        .environments
        .iter()
        .find(|e| e.id == id)
        .map(|e| variable_rows(e.variables.iter()))
        .unwrap_or_default();
    state.sidebar.env_editing = Some(id);
    state.sidebar.env_edit_rows = rows;
}

/// Applies one row's edit to the row and writes every row back to the
/// environment. Stored values a script changed meanwhile are merged into the
/// rows first, so they survive typing in another row.
fn edit_row(
    state: &mut AppState,
    env_id: &str,
    row: &str,
    edit: impl FnOnce(&mut crate::domain::environment::EnvVariable),
) {
    if state.sidebar.env_editing.as_deref() != Some(env_id) {
        return;
    }
    state.sidebar.sync_env_rows(&state.environments);
    let Some(entry) = state.sidebar.env_edit_rows.iter_mut().find(|r| r.id == row) else { return };
    edit(entry);
    persist_rows(state, env_id);
}

fn remove_row(state: &mut AppState, env_id: &str, row: &str) {
    if state.sidebar.env_editing.as_deref() != Some(env_id) {
        return;
    }
    state.sidebar.sync_env_rows(&state.environments);
    let Some(i) = state.sidebar.env_edit_rows.iter().position(|r| r.id == row) else { return };
    state.sidebar.env_edit_rows.remove(i);
    persist_rows(state, env_id);
}

/// Rebuilds the environment's variables from the editor rows, skipping blank
/// keys. The env tables are the source of truth while the editor is open;
/// duplicates are kept so removing the first lets the next win, as before.
fn persist_rows(state: &mut AppState, env_id: &str) {
    let rows = state.sidebar.env_edit_rows.clone();
    let variables: Vec<_> = rows
        .into_iter()
        .filter(|r| !r.key.trim().is_empty())
        .map(|mut row| {
            row.key = row.key.trim().to_owned();
            if row.id.is_empty() {
                row.id = uuid::Uuid::new_v4().to_string();
            }
            row
        })
        .collect();
    if let Some(env) = state.environments.iter_mut().find(|e| e.id == env_id) {
        env.variables = variables;
        let env = env.clone();
        save(state, &env);
    }
}

fn save(state: &mut AppState, env: &AppEnvironment) {
    state.write(vec![Change::PutEnvironment(env.clone())]);
}

#[cfg(test)]
mod tests {
    use crate::message::{Message, SidebarMsg};

    fn send(state: &mut crate::app::AppState, msg: SidebarMsg) {
        let _ = crate::app::update::update(state, Message::Sidebar(msg));
    }

    fn row(state: &crate::app::AppState, index: usize) -> String {
        state.sidebar.env_edit_rows[index].id.clone()
    }

    #[test]
    fn variable_edits_save_trimmed_keys_and_skip_blank_ones() {
        let dir = crate::test_support::TempDir::new("env-edit");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let id = state.environments[0].id.clone();
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(id.clone()));
        send(&mut state, SidebarMsg::EnvironmentVarAdded(id.clone()));
        send(&mut state, SidebarMsg::EnvironmentVarAdded(id.clone()));
        let first = row(&state, 0);
        send(&mut state, SidebarMsg::EnvironmentVarKeyChanged(id.clone(), first.clone(), " base_url ".into()));
        send(&mut state, SidebarMsg::EnvironmentVarValueChanged(id.clone(), first.clone(), "https://x".into()));
        let vars = &state.environments[0];
        assert_eq!(vars.get("base_url"), Some("https://x"));
        assert_eq!(vars.variables.len(), 1, "the blank second row is not saved");

        send(&mut state, SidebarMsg::EnvironmentVarRemoved(id.clone(), first));
        assert!(state.environments[0].variables.is_empty());
    }

    fn editing(vars: &[(&str, &str)]) -> (crate::app::AppState, crate::test_support::TempDir, String) {
        let dir = crate::test_support::TempDir::new("env-rows");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let id = state.environments[0].id.clone();
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(id.clone()));
        for (index, (key, value)) in vars.iter().enumerate() {
            send(&mut state, SidebarMsg::EnvironmentVarAdded(id.clone()));
            let r = row(&state, index);
            send(&mut state, SidebarMsg::EnvironmentVarKeyChanged(id.clone(), r.clone(), (*key).into()));
            send(&mut state, SidebarMsg::EnvironmentVarValueChanged(id.clone(), r, (*value).into()));
        }
        (state, dir, id)
    }

    #[test]
    fn a_value_a_script_set_survives_typing_in_another_row() {
        let (mut state, dir, id) = editing(&[("base", "https://x"), ("token", "old")]);
        state.environments[0].set("token", "fresh".into());
        state.environments[0].set("session", "s1".into());
        let base = row(&state, 0);
        send(&mut state, SidebarMsg::EnvironmentVarValueChanged(id.clone(), base, "https://y".into()));
        let vars = &state.environments[0];
        assert_eq!((vars.get("base"), vars.get("token"), vars.get("session")), (Some("https://y"), Some("fresh"), Some("s1")));
        let shown = state.sidebar.env_edit_rows.iter().any(|r| (r.key.as_str(), r.value.as_str()) == ("token", "fresh"));
        assert!(shown, "the rows show the new value");
        drop(state);
        let stored = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(stored.environments[0].get("token"), Some("fresh"));
    }

    #[test]
    fn a_repeated_key_is_flagged_and_takes_over_once_the_first_goes() {
        let (mut state, _dir, id) = editing(&[("a", "1"), ("a", "2")]);
        let rows = &state.sidebar.env_edit_rows;
        assert!(!crate::state::sidebar::shadowed(rows, 0) && crate::state::sidebar::shadowed(rows, 1));
        assert_eq!(state.environments[0].get("a"), Some("1"), "the first row wins");
        let first = row(&state, 0);
        send(&mut state, SidebarMsg::EnvironmentVarRemoved(id, first));
        assert_eq!(state.environments[0].get("a"), Some("2"));
    }

    #[test]
    fn a_message_for_a_removed_variable_row_never_lands_on_another() {
        let (mut state, _dir, id) = editing(&[("a", "1"), ("b", "2")]);
        let first = row(&state, 0);
        for _ in 0..2 {
            send(&mut state, SidebarMsg::EnvironmentVarRemoved(id.clone(), first.clone()));
        }
        send(&mut state, SidebarMsg::EnvironmentVarValueChanged(id, first, "x".into()));
        let vars = &state.environments[0];
        assert_eq!((vars.variables.len(), vars.get("b")), (1, Some("2")), "the double remove took one variable");
    }

    #[test]
    fn variable_metadata_is_saved_and_reloaded() {
        use crate::domain::environment::VariableKind;
        let (mut state, dir, id) = editing(&[("token", "s3cret")]);
        let row_id = row(&state, 0);
        send(&mut state, SidebarMsg::EnvironmentVarKindChanged(id.clone(), row_id.clone(), VariableKind::Number));
        send(&mut state, SidebarMsg::EnvironmentVarSecretToggled(id.clone(), row_id.clone()));
        send(&mut state, SidebarMsg::EnvironmentVarDescriptionChanged(id.clone(), row_id.clone(), "api token".into()));
        send(&mut state, SidebarMsg::EnvironmentVarToggled(id.clone(), row_id));
        let stored = &state.environments[0].variables[0];
        assert_eq!(stored.kind, VariableKind::Number);
        assert!(stored.secret);
        assert!(!stored.enabled);
        assert_eq!(stored.description, "api token");
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        let stored = &reloaded.environments[0].variables[0];
        assert_eq!(stored.kind, VariableKind::Number);
        assert!(stored.secret && !stored.enabled);
        assert_eq!(stored.description, "api token");
    }

    #[test]
    fn environment_colour_and_parent_are_saved() {
        let dir = crate::test_support::TempDir::new("env-meta");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, SidebarMsg::EnvironmentCreated);
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let (child, parent) = (state.environments[0].id.clone(), state.environments[1].id.clone());
        send(&mut state, SidebarMsg::EnvironmentColorChanged(child.clone(), Some("#3b82f6".into())));
        send(&mut state, SidebarMsg::EnvironmentParentChanged(child.clone(), Some(parent.clone())));
        assert_eq!(state.environments[0].color.as_deref(), Some("#3b82f6"));
        assert_eq!(state.environments[0].parent_id.as_deref(), Some(parent.as_str()));
        // A cycle is refused.
        send(&mut state, SidebarMsg::EnvironmentParentChanged(parent.clone(), Some(child.clone())));
        assert_eq!(state.environments[1].parent_id, None);
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(reloaded.environments[0].parent_id.as_deref(), Some(parent.as_str()));
    }

    #[test]
    fn selecting_an_environment_persists_only_the_active_flag() {
        let dir = crate::test_support::TempDir::new("env-select");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, SidebarMsg::EnvironmentCreated);
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let (first, second) = (state.environments[0].id.clone(), state.environments[1].id.clone());
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(first.clone()));
        send(&mut state, SidebarMsg::EnvironmentVarAdded(first.clone()));
        let token = row(&state, 0);
        send(&mut state, SidebarMsg::EnvironmentVarKeyChanged(first.clone(), token, "token".into()));
        state.environments[0].variables.clear();

        send(&mut state, SidebarMsg::EnvironmentSelected(second.clone()));
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        let active: Vec<&str> = reloaded.environments.iter().filter(|e| e.is_active).map(|e| e.id.as_str()).collect();
        assert_eq!(active, vec![second.as_str()]);
        let kept = reloaded.environments.iter().find(|e| e.id == first).unwrap();
        assert!(kept.get("token").is_some(), "selecting never rewrites other environments' variables");

        drop(reloaded);
        let mut reloaded = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut reloaded, SidebarMsg::EnvironmentSelected(String::new()));
        assert!(reloaded.environments.iter().all(|e| !e.is_active), "No env clears the active environment");
        drop(reloaded);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert!(reloaded.environments.iter().all(|e| !e.is_active));
    }

    #[test]
    fn the_curl_dialog_resolves_variables_unless_asked_to_keep_them() {
        let dir = crate::test_support::TempDir::new("curl-vars");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let id = state.environments[0].id.clone();
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(id.clone()));
        send(&mut state, SidebarMsg::EnvironmentVarAdded(id.clone()));
        let base = row(&state, 0);
        send(&mut state, SidebarMsg::EnvironmentVarKeyChanged(id.clone(), base.clone(), "base".into()));
        send(&mut state, SidebarMsg::EnvironmentVarValueChanged(id.clone(), base, "https://api.example".into()));
        send(&mut state, SidebarMsg::EnvironmentSelected(id));
        let request = |state: &mut crate::app::AppState, msg| {
            let _ = crate::app::update::update(state, Message::Request(msg));
        };
        request(&mut state, crate::message::RequestMsg::UrlChanged("{{base}}/users".into()));
        request(&mut state, crate::message::RequestMsg::ExportCurl);
        assert!(state.codegen_snippet.contains("https://api.example/users"), "{}", state.codegen_snippet);
        request(&mut state, crate::message::RequestMsg::CodegenKeepVariablesToggled);
        assert!(state.codegen_snippet.contains("{{base}}/users"), "{}", state.codegen_snippet);
    }
}
