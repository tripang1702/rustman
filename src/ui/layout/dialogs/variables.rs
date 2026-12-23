//! The variables editor dialog for collections, folders and the workspace.

use iced::widget::{Space, column, container};
use iced::{Element, Length, Padding};

use crate::app::AppState;
use crate::message::{Message, SidebarMsg, VariablesDialogMsg, VariablesTarget};
use crate::ui::components::vars_table::{VarActions, variables_table};
use crate::ui::components::scroll;
use crate::ui::theme::{SPACE_MD, SPACE_XS, TEXT_SM};

use super::{Dialog, cancel, title};

const WIDTH: f32 = 720.0;
const TABLE_HEIGHT: f32 = 280.0;

pub(in crate::ui::layout) fn variables_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let Some(dialog) = &state.sidebar.variables_dialog else {
        return Space::new().into();
    };
    let (title_text, subtitle) = match &dialog.target {
        VariablesTarget::Collection(id) => {
            let name = state.collections.iter().find(|c| &c.id == id).map_or("Collection", |c| c.name.as_str());
            (format!("Variables · {name}"), "These variables are available to every request in the collection.")
        }
        VariablesTarget::Folder(id) => {
            let name = state.groups.iter().find(|g| &g.id == id).map_or("Folder", |g| g.name.as_str());
            (format!("Variables · {name}"), "These variables apply to requests in this folder and its subfolders.")
        }
        VariablesTarget::Global => (
            "Global variables".to_owned(),
            "These variables are available to every request in the workspace.",
        ),
    };
    let send = |msg| Message::Sidebar(SidebarMsg::VariablesDialog(msg));
    let actions = VarActions {
        add: send(VariablesDialogMsg::Added),
        remove: std::rc::Rc::new(move |row| Message::Sidebar(SidebarMsg::VariablesDialog(VariablesDialogMsg::Removed(row)))),
        toggle: std::rc::Rc::new(move |row| Message::Sidebar(SidebarMsg::VariablesDialog(VariablesDialogMsg::Toggled(row)))),
        key: std::rc::Rc::new(move |row, key| {
            Message::Sidebar(SidebarMsg::VariablesDialog(VariablesDialogMsg::KeyChanged(row, key)))
        }),
        value: std::rc::Rc::new(move |row, value| {
            Message::Sidebar(SidebarMsg::VariablesDialog(VariablesDialogMsg::ValueChanged(row, value)))
        }),
        kind: std::rc::Rc::new(move |row, kind| {
            Message::Sidebar(SidebarMsg::VariablesDialog(VariablesDialogMsg::KindChanged(row, kind)))
        }),
        secret: std::rc::Rc::new(move |row| {
            Message::Sidebar(SidebarMsg::VariablesDialog(VariablesDialogMsg::SecretToggled(row)))
        }),
        description: std::rc::Rc::new(move |row, description| {
            Message::Sidebar(SidebarMsg::VariablesDialog(VariablesDialogMsg::DescriptionChanged(row, description)))
        }),
    };
    let table = variables_table(
        t,
        &dialog.rows,
        &actions,
        &state.chrome.revealed_variables,
        false,
        None,
        "Add variable",
    );
    let scrolled = scroll::vertical(
        t,
        container(table)
            .width(Length::Fill)
            .padding(Padding {
                top: SPACE_XS,
                ..Padding::ZERO
            }),
    )
    .height(Length::Fixed(TABLE_HEIGHT));
    let body = column![
        container(crate::ui::widgets::font::text(subtitle).size(TEXT_SM).color(t.on_raised.text_muted))
            .padding(Padding { bottom: SPACE_MD, ..Padding::ZERO }),
        scrolled,
    ];
    Dialog {
        width: WIDTH,
        title: title(t, title_text),
        subtitle: None,
        body: body.into(),
        footer: vec![cancel(t, "Done", send(VariablesDialogMsg::Closed))],
        dismiss: send(VariablesDialogMsg::Closed),
    }
    .view(t)
}

#[cfg(test)]
mod tests {
    use crate::domain::collection::Collection;
    use crate::domain::environment::EnvVariable;
    use crate::domain::group::Group;
    use crate::message::VariablesTarget;
    use crate::state::sidebar::VariablesDialog;

    #[test]
    fn the_variables_dialog_renders_for_every_scope() {
        let dir = crate::test_support::TempDir::new("variables-dialog");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let collection = Collection::new("API".into());
        let collection_id = collection.id.clone();
        state.collections.push(collection);
        let group = Group::new(collection_id.clone(), true, "Auth".into(), 0);
        let group_id = group.id.clone();
        state.groups.push(group);
        for target in [
            VariablesTarget::Collection(collection_id),
            VariablesTarget::Folder(group_id),
            VariablesTarget::Global,
        ] {
            state.sidebar.variables_dialog = Some(VariablesDialog {
                target,
                rows: vec![EnvVariable::new("token".into(), "s3cret".into())],
            });
            let _ = super::variables_dialog(&state);
        }
    }
}
