//! The request Vars tab: variables that apply to this request only and win
//! over folder, environment, collection and global scopes.

use std::collections::HashSet;

use iced::widget::{column, text};
use iced::{Element, Length};

use crate::message::{Message, RequestMsg};
use crate::state::tabs::RequestTabState;
use crate::ui::components::scroll;
use crate::ui::components::vars_table::{VarActions, variables_table};
use crate::ui::theme::{SPACE_LG, SPACE_MD, TEXT_SM, Tokens};

const HELP: &str = "Variables defined here apply only to this request. They override folder, environment, collection and global variables.";

pub fn view<'a>(tab: &'a RequestTabState, revealed: &'a HashSet<String>, t: &'a Tokens) -> Element<'a, Message> {
    let actions = VarActions {
        add: Message::Request(RequestMsg::VarAdded),
        remove: std::rc::Rc::new(|row| Message::Request(RequestMsg::VarRemoved(row))),
        toggle: std::rc::Rc::new(|row| Message::Request(RequestMsg::VarToggled(row))),
        key: std::rc::Rc::new(|row, key| Message::Request(RequestMsg::VarKeyChanged(row, key))),
        value: std::rc::Rc::new(|row, value| Message::Request(RequestMsg::VarValueChanged(row, value))),
        kind: std::rc::Rc::new(|row, kind| Message::Request(RequestMsg::VarKindChanged(row, kind))),
        secret: std::rc::Rc::new(|row| Message::Request(RequestMsg::VarSecretToggled(row))),
        description: std::rc::Rc::new(|row, description| Message::Request(RequestMsg::VarDescriptionChanged(row, description))),
    };
    let table = variables_table(t, &tab.request_vars, &actions, revealed, false, "Add variable");
    let content = column![
        text(HELP).size(TEXT_SM).color(t.text_muted),
        table,
    ]
    .spacing(SPACE_MD)
    .padding(SPACE_LG)
    .width(Length::Fill);
    scroll::vertical(t, content).height(Length::Fill).into()
}

#[cfg(test)]
mod tests {
    use crate::domain::environment::EnvVariable;
    use crate::state::tabs::{Completion, CompletionField};

    #[test]
    fn the_request_vars_tab_and_completion_popup_render() {
        let dir = crate::test_support::TempDir::new("request-vars-view");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        {
            let tab = state.tabs.active_tab_mut();
            let mut secret = EnvVariable::new("token".into(), "s3cret".into());
            secret.secret = true;
            tab.request_vars.push(secret);
            tab.completion = Some(Completion {
                field: CompletionField::Url,
                query: String::new(),
            });
        }
        let tab = state.tabs.active_tab();
        let scope = state.scope_for_tab(tab, None);
        let entries = super::super::completion::matching(tab, &scope);
        assert_eq!(entries.len(), 1);
        let t = state.tokens();
        let _ = super::view(tab, &state.chrome.revealed_variables, t);
        let _ = super::super::completion::view(entries, t);
    }
}
