//! Environments: one row each, the active one marked like a selection, and
//! the open one's variables, colour and parent environment.

use iced::widget::{Space, button as iced_button, column, container, hover, row, stack};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::app::AppState;
use crate::domain::environment::AppEnvironment;
use crate::message::{Message, SidebarMsg, VariablesTarget};
use crate::state::sidebar::{RenameTarget, rename_input_id};
use crate::ui::components::button::{self, Size, Variant, button_with_icon};
use crate::ui::components::icon_button::{IconSize, icon_button, icon_button_toggled};
use crate::ui::components::menu::{self, Align, Entry, Item};
use crate::ui::components::vars_table::{VarActions, variables_table};
#[cfg(test)]
use crate::domain::environment::EnvVariable;
#[cfg(test)]
use std::collections::HashSet;
use crate::ui::components::{field, hairline, scroll, tooltip};
use crate::ui::icons;
use crate::ui::theme::{
    LINE_MD, LINE_SM, line,
    CONTROL_SM, HAIRLINE, ICON_LG, ICON_SM, RADIUS_XS, ROW_HEIGHT, SPACE_LG, SPACE_MD, SPACE_XL,
    SPACE_XS, TAB_INDICATOR, TAB_STRIP_HEIGHT, TEXT_CAPTION, TEXT_LG, TEXT_MD, TEXT_SM, Tokens,
    ui_font, ui_font_medium,
};
use crate::ui::widgets::font::{pick_list, text, text_input};

/// The chevron box in front of each name, as in the collections tree.
const DISCLOSURE: f32 = ICON_LG;
/// Where names and variables start: under the parent's name.
const INSET: f32 = SPACE_MD + DISCLOSURE + SPACE_XS;
/// Room kept free at the right for the row's "…" or remove button.
const ACTIONS: f32 = CONTROL_SM + SPACE_MD;
const MENU_WIDTH: f32 = 200.0;

/// Preset environment accent colours, as stored in `AppEnvironment.color`.
const COLORS: [(&str, &str); 8] = [
    ("#ef4444", "Red"),
    ("#f97316", "Orange"),
    ("#eab308", "Yellow"),
    ("#22c55e", "Green"),
    ("#14b8a6", "Teal"),
    ("#3b82f6", "Blue"),
    ("#8b5cf6", "Purple"),
    ("#ec4899", "Pink"),
];

pub fn view(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let body: Element<'_, Message> = if state.environments.is_empty() {
        empty_state(t)
    } else {
        let mut list = column![].padding([SPACE_XS, 0.0]);
        for env in &state.environments {
            list = list.push(environment_row(state, t, env));
            if state.sidebar.env_editing.as_deref() == Some(env.id.as_str()) {
                list = list.push(environment_editor(state, t, env));
            }
        }
        scroll::vertical(t, list).height(Length::Fill).into()
    };
    super::undo::layer(state, column![header(t), hairline(t), body].height(Length::Fill).into())
}

fn header<'a>(t: &'static Tokens) -> Element<'a, Message> {
    let globals = icon_button(t, icons::braces(), IconSize::Small)
        .on_press(Message::Sidebar(SidebarMsg::VariablesOpened(VariablesTarget::Global)));
    let globals = tooltip::tooltip(t, globals, "Global variables", None);
    let new = button_with_icon(t, icons::plus(), "New", Variant::Secondary, Size::Regular)
        .on_press(Message::Sidebar(SidebarMsg::EnvironmentCreated));
    container(
        row![
            text("Environments").size(TEXT_LG).font(ui_font_medium()).color(t.text),
            Space::new().width(Length::Fill),
            globals,
            new,
        ]
        .spacing(SPACE_XS)
        .align_y(Alignment::Center),
    )
    .height(TAB_STRIP_HEIGHT - HAIRLINE)
    .padding(Padding {
        left: SPACE_LG,
        right: SPACE_MD,
        ..Padding::ZERO
    })
    .align_y(Alignment::Center)
    .into()
}

fn environment_row<'a>(state: &'a AppState, t: &'static Tokens, env: &'a AppEnvironment) -> Element<'a, Message> {
    let open = state.sidebar.env_editing.as_deref() == Some(env.id.as_str());
    if state.sidebar.renaming.as_ref().is_some_and(|r| r.target.id() == env.id) {
        return rename_row(t, &env.name);
    }
    let chevron = if open { icons::chevron_down() } else { icons::chevron_right() };
    let mut content = row![
        container(chevron.size(ICON_SM).color(t.text_muted)).center_x(DISCLOSURE).center_y(DISCLOSURE),
        Space::new().width(SPACE_XS),
    ]
    .align_y(Alignment::Center);
    if let Some(color) = env.color.as_deref().and_then(parse_color) {
        content = content.push(
            container(Space::new().width(8.0).height(8.0))
                .style(move |_| container::Style {
                    background: Some(Background::Color(color)),
                    border: Border {
                        radius: RADIUS_XS.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
        )
        .push(Space::new().width(SPACE_XS));
    }
    content = content.push(
        text(env.name.as_str())
            .size(TEXT_MD)
            .font(if env.is_active { ui_font_medium() } else { ui_font() })
            .color(t.text)
            .width(Length::Fill)
            .wrapping(iced_core::text::Wrapping::None),
    );
    if env.is_active {
        content = content.push(text("Active").size(TEXT_CAPTION).font(ui_font_medium()).color(t.accent_text));
    }
    let active = env.is_active;
    let fill = active.then_some(t.accent_soft);
    let inset = if active { SPACE_MD - TAB_INDICATOR } else { SPACE_MD };
    let padded = container(content).height(Length::Fill).align_y(Alignment::Center).padding(Padding {
        left: inset,
        right: ACTIONS,
        ..Padding::ZERO
    });
    let inner: Element<'a, Message> = if active {
        row![accent_bar(t), padded].into()
    } else {
        padded.into()
    };
    let base = iced_button(inner)
        .on_press(Message::Sidebar(SidebarMsg::EnvironmentToggleEdit(env.id.clone())))
        .width(Length::Fill)
        .height(ROW_HEIGHT)
        .padding(0)
        .style(move |_, status| {
            use iced::widget::button::Status;
            let hovered = matches!(status, Status::Hovered | Status::Pressed);
            iced::widget::button::Style {
                background: fill.or(hovered.then_some(t.hover)).map(Background::Color),
                text_color: t.text,
                ..Default::default()
            }
        });
    let menu_open = state.sidebar.context_menu.as_deref() == Some(env.id.as_str());
    let more = icon_button_toggled(t, icons::more(), IconSize::Small, menu_open)
        .on_press(Message::Sidebar(SidebarMsg::ContextMenuOpened(env.id.clone())));
    let actions = container(more)
        .width(Length::Fill)
        .height(ROW_HEIGHT)
        .align_x(Alignment::End)
        .align_y(Alignment::Center)
        .padding(Padding {
            right: SPACE_XS,
            ..Padding::ZERO
        });
    if !menu_open {
        return hover(base, actions);
    }
    let panel = menu::panel(t, environment_menu(t, env), MENU_WIDTH);
    menu::popover(stack![base, actions], Some(panel), Align::End, Message::Sidebar(SidebarMsg::ContextMenuClosed))
}

fn environment_menu(t: &'static Tokens, env: &AppEnvironment) -> Vec<Entry<'static, Message>> {
    let side = Message::Sidebar;
    let mut entries = Vec::new();
    if !env.is_active {
        entries.push(Item::new("Use this environment", side(SidebarMsg::EnvironmentSelected(env.id.clone()))).icon(icons::check()).into());
    }
    entries.push(
        Item::new("Rename", side(SidebarMsg::RenameStarted(RenameTarget::Environment { id: env.id.clone() })))
            .icon(icons::edit())
            .into(),
    );
    entries.push(Entry::Separator);
    entries.push(
        Item::new("Delete", side(SidebarMsg::EnvironmentDeleted(env.id.clone())))
            .icon(icons::trash())
            .styled(t.on_raised.status.error, ui_font())
            .into(),
    );
    entries
}

fn accent_bar<'a>(t: &'static Tokens) -> Element<'a, Message> {
    container(Space::new().width(TAB_INDICATOR).height(Length::Fill))
        .style(move |_| container::Style {
            background: Some(Background::Color(t.accent)),
            ..Default::default()
        })
        .into()
}

fn rename_row<'a>(t: &'static Tokens, name: &'a str) -> Element<'a, Message> {
    let input = text_input("Name", name)
        .id(rename_input_id())
        .on_input(|name| Message::Sidebar(SidebarMsg::RenameEdited(name)))
        .on_submit(Message::Sidebar(SidebarMsg::RenameFinished))
        .size(TEXT_MD)
        .padding([2.0, SPACE_XS + 2.0])
        .style(move |_, status| field::field(t, status));
    container(input)
        .padding(Padding {
            left: INSET - SPACE_XS - 2.0,
            right: SPACE_MD,
            ..Padding::ZERO
        })
        .height(ROW_HEIGHT)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
}

/// The open environment's colour, parent picker and variable table.
fn environment_editor<'a>(state: &'a AppState, t: &'static Tokens, env: &'a AppEnvironment) -> Element<'a, Message> {
    let meta = column![
        colour_picker(t, env),
        parent_picker(t, env, &state.environments),
    ]
    .spacing(SPACE_XS)
    .padding(Padding {
        left: INSET,
        right: SPACE_XS,
        top: SPACE_XS,
        bottom: SPACE_XS,
        ..Padding::ZERO
    });
    let env_id = env.id.clone();
    let actions = VarActions {
        add: Message::Sidebar(SidebarMsg::EnvironmentVarAdded(env_id.clone())),
        remove: {
            let env_id = env_id.clone();
            std::rc::Rc::new(move |row| Message::Sidebar(SidebarMsg::EnvironmentVarRemoved(env_id.clone(), row)))
        },
        toggle: {
            let env_id = env_id.clone();
            std::rc::Rc::new(move |row| Message::Sidebar(SidebarMsg::EnvironmentVarToggled(env_id.clone(), row)))
        },
        key: {
            let env_id = env_id.clone();
            std::rc::Rc::new(move |row, key| Message::Sidebar(SidebarMsg::EnvironmentVarKeyChanged(env_id.clone(), row, key)))
        },
        value: {
            let env_id = env_id.clone();
            std::rc::Rc::new(move |row, value| Message::Sidebar(SidebarMsg::EnvironmentVarValueChanged(env_id.clone(), row, value)))
        },
        kind: {
            let env_id = env_id.clone();
            std::rc::Rc::new(move |row, kind| Message::Sidebar(SidebarMsg::EnvironmentVarKindChanged(env_id.clone(), row, kind)))
        },
        secret: {
            let env_id = env_id.clone();
            std::rc::Rc::new(move |row| Message::Sidebar(SidebarMsg::EnvironmentVarSecretToggled(env_id.clone(), row)))
        },
        description: {
            let env_id = env_id.clone();
            std::rc::Rc::new(move |row, description| {
                Message::Sidebar(SidebarMsg::EnvironmentVarDescriptionChanged(env_id.clone(), row, description))
            })
        },
    };
    let table = variables_table(
        t,
        &state.sidebar.env_edit_rows,
        &actions,
        &state.chrome.revealed_variables,
        true,
        None,
        "Add variable",
    );
    column![
        meta,
        container(table).padding(Padding {
            left: INSET,
            right: SPACE_XS,
            ..Padding::ZERO
        }),
        Space::new().height(SPACE_XS),
    ]
    .into()
}

fn colour_picker<'a>(t: &'static Tokens, env: &'a AppEnvironment) -> Element<'a, Message> {
    let mut swatches = row![].spacing(SPACE_XS).align_y(Alignment::Center);
    swatches = swatches.push(swatch(t, env, None, "No colour"));
    for (hex, name) in COLORS {
        swatches = swatches.push(swatch(t, env, Some(hex), name));
    }
    row![
        text("Colour").size(TEXT_CAPTION).color(t.text_muted),
        swatches,
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center)
    .into()
}

fn swatch<'a>(t: &'static Tokens, env: &'a AppEnvironment, hex: Option<&'static str>, name: &'static str) -> Element<'a, Message> {
    let selected = env.color.as_deref() == hex;
    let color = hex.and_then(parse_color).unwrap_or(t.text_subtle);
    let button = iced_button(Space::new().width(12.0).height(12.0))
        .padding(2.0)
        .on_press(Message::Sidebar(SidebarMsg::EnvironmentColorChanged(
            env.id.clone(),
            hex.map(str::to_owned),
        )))
        .style(move |_, status| {
            use iced::widget::button::Status;
            let hovered = matches!(status, Status::Hovered | Status::Pressed);
            iced::widget::button::Style {
                background: (hex.is_some() || hovered).then_some(Background::Color(color)),
                border: Border {
                    color: if selected { t.text } else { t.border_strong },
                    width: if selected { 2.0 } else { HAIRLINE },
                    radius: RADIUS_XS.into(),
                },
                ..Default::default()
            }
        });
    tooltip::tooltip(t, button, name, None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParentChoice {
    id: Option<String>,
    label: String,
}

impl std::fmt::Display for ParentChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

fn parent_picker<'a>(t: &'static Tokens, env: &'a AppEnvironment, environments: &'a [AppEnvironment]) -> Element<'a, Message> {
    let choices: Vec<ParentChoice> = std::iter::once(ParentChoice {
        id: None,
        label: "No parent".to_owned(),
    })
    .chain(
        environments
            .iter()
            .filter(|e| e.id != env.id)
            .map(|e| ParentChoice {
                id: Some(e.id.clone()),
                label: e.name.clone(),
            }),
    )
    .collect();
    let current = choices
        .iter()
        .find(|c| c.id == env.parent_id)
        .cloned()
        .unwrap_or_else(|| choices[0].clone());
    let env_id = env.id.clone();
    row![
        text("Parent").size(TEXT_CAPTION).color(t.text_muted),
        pick_list(choices, Some(current), move |choice: ParentChoice| {
            Message::Sidebar(SidebarMsg::EnvironmentParentChanged(env_id.clone(), choice.id))
        })
        .text_size(TEXT_CAPTION)
        .padding([2.0, SPACE_XS])
        .style(crate::ui::styles::pick_list)
        .width(Length::Fixed(140.0)),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center)
    .into()
}

fn parse_color(hex: &str) -> Option<Color> {
    let hex = hex.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|v| f32::from(v) / 255.0);
    Some(Color {
        r: channel(0)?,
        g: channel(2)?,
        b: channel(4)?,
        a: 1.0,
    })
}

fn empty_state<'a>(t: &'static Tokens) -> Element<'a, Message> {
    let create = button_with_icon(t, icons::plus(), "Create an environment", Variant::Secondary, Size::Regular)
        .on_press(Message::Sidebar(SidebarMsg::EnvironmentCreated));
    let globals = button::button(t, "Global variables", Variant::Ghost, Size::Compact)
        .on_press(Message::Sidebar(SidebarMsg::VariablesOpened(VariablesTarget::Global)));
    container(
        column![
            text("No environments yet").size(TEXT_MD).line_height(line(LINE_MD)).font(ui_font_medium()).color(t.text),
            text("Environments hold variables such as base_url. Use them as {{base_url}} in URLs, params, headers and bodies.")
                .size(TEXT_SM)
                .line_height(line(LINE_SM))
                .color(t.text_muted),
            Space::new().height(SPACE_XS),
            create,
            globals,
        ]
        .spacing(SPACE_XS),
    )
    .padding([SPACE_XL, SPACE_LG])
    .into()
}

#[cfg(test)]
mod tests {
    use iced::advanced::widget::Tree;
    use iced::advanced::widget::tree::Tag;

    use super::*;

    type InputState = iced::widget::text_input::State<<iced::Renderer as iced::advanced::text::Renderer>::Paragraph>;

    fn first_input(tree: &mut Tree) -> Option<&mut InputState> {
        if tree.tag == Tag::of::<InputState>() {
            return Some(tree.state.downcast_mut::<InputState>());
        }
        tree.children.iter_mut().find_map(first_input)
    }

    /// iced rebuilds a widget's state, focus included, when its place in
    /// the tree changes kind. Typing a name that repeats an earlier one
    /// flags the row, and the field being typed in must keep the keyboard.
    #[test]
    fn the_name_field_keeps_focus_when_it_becomes_a_duplicate() {
        let t = crate::ui::theme::Tokens::for_theme(0);
        let typed = |key: &str| EnvVariable::new(key.to_owned(), "x".to_owned());
        let (before, after) = (typed("bas"), typed("base"));
        let rows_before = [before.clone(), before];
        let rows_after = [after.clone(), after];
        let actions = VarActions {
            add: Message::Sidebar(SidebarMsg::EnvironmentVarAdded("env".into())),
            remove: std::rc::Rc::new(|row| Message::Sidebar(SidebarMsg::EnvironmentVarRemoved("env".into(), row))),
            toggle: std::rc::Rc::new(|row| Message::Sidebar(SidebarMsg::EnvironmentVarToggled("env".into(), row))),
            key: std::rc::Rc::new(|row, key| Message::Sidebar(SidebarMsg::EnvironmentVarKeyChanged("env".into(), row, key))),
            value: std::rc::Rc::new(|row, value| Message::Sidebar(SidebarMsg::EnvironmentVarValueChanged("env".into(), row, value))),
            kind: std::rc::Rc::new(|row, kind| Message::Sidebar(SidebarMsg::EnvironmentVarKindChanged("env".into(), row, kind))),
            secret: std::rc::Rc::new(|row| Message::Sidebar(SidebarMsg::EnvironmentVarSecretToggled("env".into(), row))),
            description: std::rc::Rc::new(|row, description| {
                Message::Sidebar(SidebarMsg::EnvironmentVarDescriptionChanged("env".into(), row, description))
            }),
        };
        let revealed = HashSet::new();
        let mut tree = Tree::new(variables_table(t, &rows_before, &actions, &revealed, true, None, "Add variable"));
        first_input(&mut tree).expect("the name field").focus();

        tree.diff(variables_table(t, &rows_after, &actions, &revealed, true, None, "Add variable"));
        assert!(first_input(&mut tree).is_some_and(|input| input.is_focused()));
    }

    #[test]
    fn the_environment_editor_renders_metadata_colour_and_parent() {
        let dir = crate::test_support::TempDir::new("env-editor-view");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let mut parent = AppEnvironment::new("parent".into(), "Base".into());
        parent.is_active = true;
        let mut child = AppEnvironment::new("child".into(), "Staging".into());
        child.color = Some("#3b82f6".into());
        child.parent_id = Some("parent".into());
        let mut secret = EnvVariable::new("token".into(), "s3cret".into());
        secret.secret = true;
        secret.description = "api token".into();
        child.variables.push(secret);
        state.environments = vec![parent, child];
        state.sidebar.env_editing = Some("child".into());
        state.sidebar.env_edit_rows = crate::state::sidebar::variable_rows(state.environments[1].variables.iter());
        let _ = super::view(&state);
    }
}
