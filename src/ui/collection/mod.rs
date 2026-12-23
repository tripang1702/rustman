//! The dedicated, non-modal collection settings page shown in the main area.
//! It mirrors Bruno's collection settings tabs: Overview, Headers, Vars,
//! Auth, Script, Tests, Protobuf and Settings.

mod auth;
mod settings;

use std::rc::Rc;

use iced::widget::{Space, checkbox, column, container, row, text_editor};
use iced::{Alignment, Background, Border, Element, Length, Padding};

use crate::app::AppState;
use crate::domain::collection::{Collection, ScriptFlow};
use crate::message::{CollectionMsg, Message};
use crate::state::collection_page::{
    CollectionPageState, CollectionTab, CollectionVarsPart,
};
use crate::ui::components::button::{self, Size, Variant};
use crate::ui::components::icon_button::{IconSize, icon_button};
use crate::ui::components::kv_table::{Actions as KvActions, Row as KvRow, kv_table};
use crate::ui::components::tab_bar::{Tab, TabBar};
use crate::ui::components::vars_table::{VarActions, variables_table};
use crate::ui::components::{field, scroll, tooltip};
use crate::ui::icons;
use crate::ui::styles;
use crate::ui::theme::{
    CONTROL_MD, HAIRLINE, ICON_MD, LINE_LG, mono, RADIUS_SM, SPACE_2XL, SPACE_LG, SPACE_MD,
    SPACE_XL, SPACE_XS, TAB_STRIP_HEIGHT, TEXT_CAPTION, TEXT_LG, TEXT_MD, TEXT_SM, Tokens,
    ui_font_medium, line,
};
use crate::ui::widgets::kv_table as bulk;
use crate::ui::widgets::font::{pick_list, text, text_input};

const CONTENT_WIDTH: f32 = 760.0;
const SCRIPT_HEIGHT: f32 = 260.0;
const CHECKBOX: f32 = 14.0;
const ROW_GAP: f32 = 6.0;

pub fn view<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let Some(page) = state.collection_page.as_ref() else {
        return Space::new().into();
    };
    let Some(collection) = state
        .collections
        .iter()
        .find(|c| c.id == page.collection_id)
    else {
        return Space::new().into();
    };

    let header = page_header(collection, page, t);
    let mut tabs = TabBar::new(t);
    for tab in CollectionTab::ALL {
        let mut item =
            Tab::new(tab.label(), Message::Collection(CollectionMsg::TabSelected(tab)))
                .active(page.tab == tab);
        item = match tab {
            CollectionTab::Headers => item.count(page.active_headers()),
            CollectionTab::Vars => item.count(page.active_vars()),
            CollectionTab::Auth => item.dot(page.draft.auth.is_configured().then_some(t.accent)),
            CollectionTab::Script => item.dot(page.has_scripts().then_some(t.accent)),
            CollectionTab::Tests => item.dot(page.has_tests().then_some(t.accent)),
            CollectionTab::Protobuf => item.dot(page.has_protobuf().then_some(t.accent)),
            CollectionTab::Settings => item.dot(page.has_settings().then_some(t.accent)),
            CollectionTab::Overview => item,
        };
        tabs = tabs.tab(item);
    }
    let body: Element<'a, Message> = match page.tab {
        CollectionTab::Overview => overview(state, collection, page, t),
        CollectionTab::Headers => headers(page, t),
        CollectionTab::Vars => vars(page, state, t),
        CollectionTab::Auth => auth::view(page, t),
        CollectionTab::Script => script(page, t),
        CollectionTab::Tests => tests(page, t),
        CollectionTab::Protobuf => protobuf(page, t),
        CollectionTab::Settings => settings::view(page, state, t),
    };
    column![header, tabs, body]
        .spacing(0.0)
        .height(Length::Fill)
        .into()
}

fn page_header<'a>(
    collection: &'a Collection,
    page: &'a CollectionPageState,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let mut title = row![
        icons::collections().size(ICON_MD).color(t.text_muted),
        text(&collection.name)
            .size(TEXT_LG)
            .line_height(line(LINE_LG))
            .font(ui_font_medium())
            .color(t.text),
        text("Collection")
            .size(TEXT_CAPTION)
            .color(t.text_subtle),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    if page.dirty {
        title = title.push(
            text("• Unsaved changes")
                .size(TEXT_CAPTION)
                .color(t.status.warning),
        );
    }
    let mut save = button::button(t, "Save", Variant::Primary, Size::Compact);
    if page.dirty {
        save = save.on_press(Message::Collection(CollectionMsg::Saved));
    }
    let close = icon_button(t, icons::close(), IconSize::Medium)
        .on_press(Message::Collection(CollectionMsg::Closed));
    let close = tooltip(t, close, "Close collection page", None);
    container(
        row![
            title,
            Space::new().width(Length::Fill),
            save,
            close,
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center),
    )
    .height(TAB_STRIP_HEIGHT)
    .width(Length::Fill)
    .padding(Padding {
        left: SPACE_LG,
        right: SPACE_MD,
        ..Padding::ZERO
    })
    .align_y(Alignment::Center)
    .into()
}

fn overview<'a>(
    state: &'a AppState,
    collection: &'a Collection,
    page: &'a CollectionPageState,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let requests = state.requests.get(&collection.id).map_or(0, Vec::len);
    let folders = crate::app::tree::groups_under(state, &collection.id).len();
    let environments = state.environments.len();
    let active_env = state.active_env().map(|e| e.name.as_str());
    let pre_vars = page
        .variables
        .iter()
        .filter(|v| v.enabled && !v.key.trim().is_empty())
        .count();
    let post_vars = page
        .draft
        .response_vars
        .iter()
        .filter(|v| v.enabled && !v.key.trim().is_empty())
        .count();
    let created = chrono::DateTime::from_timestamp_millis(collection.created_at)
        .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| "Unknown".to_owned());

    let stats = row![
        stat_card(t, requests.to_string(), "Requests"),
        stat_card(t, folders.to_string(), "Folders"),
        stat_card(t, environments.to_string(), "Environments"),
        stat_card(t, (pre_vars + post_vars).to_string(), "Variables"),
    ]
    .spacing(SPACE_MD);

    let source: Element<'a, Message> = match &collection.source {
        Some(src) => {
            let folder = src.local_folder.as_deref();
            let (location_label, location) = match folder {
                Some(folder) => ("Folder", folder.to_owned()),
                None => ("URL", src.url.clone()),
            };
            let last_label = if folder.is_some() { "Last synced" } else { "Last fetched" };
            let last = chrono::DateTime::from_timestamp_millis(src.fetched_at)
                .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
                .unwrap_or_else(|| "Unknown".to_owned());
            column![
                info_row(t, "Source", &src.format),
                info_row(t, location_label, location),
                info_row(t, last_label, last),
            ]
            .spacing(SPACE_MD)
            .into()
        }
        None => column![info_row(t, "Location", "Local workspace")].spacing(SPACE_MD).into(),
    };

    let content = column![
        text("Collection overview")
            .size(TEXT_LG)
            .font(ui_font_medium())
            .color(t.text),
        text("A summary of what this collection contains and where it came from.")
            .size(TEXT_SM)
            .color(t.text_muted),
        Space::new().height(SPACE_MD),
        stats,
        Space::new().height(SPACE_MD),
        section_panel(
            t,
            "Details",
            column![
                info_row(t, "Name", &collection.name),
                info_row(t, "Created", created),
                info_row(
                    t,
                    "Active environment",
                    active_env.unwrap_or("None"),
                ),
                info_row(t, "Pre-request variables", pre_vars.to_string()),
                info_row(t, "Post-response variables", post_vars.to_string()),
                info_row(t, "Headers", page.active_headers().to_string()),
                source,
            ]
            .spacing(SPACE_MD)
        ),
        Space::new().height(SPACE_MD),
        text("Use the tabs above to edit headers, variables, authentication, scripts, tests, protobuf files and collection settings. Changes stay a draft until you press Save.")
            .size(TEXT_SM)
            .color(t.text_muted),
    ]
    .spacing(SPACE_MD)
    .width(Length::Fill)
    .max_width(CONTENT_WIDTH)
    .padding(SPACE_XL);

    scroll::vertical(t, content).height(Length::Fill).into()
}

fn stat_card<'a>(t: &'a Tokens, value: String, label: &'static str) -> Element<'a, Message> {
    container(
        column![
            text(value).size(TEXT_LG).font(ui_font_medium()).color(t.text),
            text(label).size(TEXT_CAPTION).color(t.text_muted),
        ]
        .spacing(2.0),
    )
    .padding(Padding {
        top: SPACE_MD,
        right: SPACE_LG,
        bottom: SPACE_MD,
        left: SPACE_LG,
    })
    .width(Length::FillPortion(1))
    .style(move |_| container::Style {
        background: Some(Background::Color(t.surface)),
        border: Border {
            color: t.border,
            width: HAIRLINE,
            radius: RADIUS_SM.into(),
        },
        ..Default::default()
    })
    .into()
}

fn info_row<'a>(
    t: &'a Tokens,
    label: &'static str,
    value: impl iced::widget::text::IntoFragment<'a>,
) -> Element<'a, Message> {
    row![
        text(label)
            .size(TEXT_SM)
            .color(t.text_muted)
            .width(170.0),
        text(value).size(TEXT_SM).color(t.text).width(Length::Fill),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Start)
    .into()
}

fn section_panel<'a>(
    t: &'a Tokens,
    title: &'static str,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    container(
        column![
            text(title)
                .size(TEXT_MD)
                .font(ui_font_medium())
                .color(t.text),
            Space::new().height(SPACE_XS),
            content.into(),
        ]
        .width(Length::Fill),
    )
    .padding(SPACE_LG)
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(t.surface)),
        border: Border {
            color: t.border,
            width: HAIRLINE,
            radius: RADIUS_SM.into(),
        },
        ..Default::default()
    })
    .into()
}

const HEADER_ACTIONS: KvActions<Message> = KvActions {
    toggle: |id| Message::Collection(CollectionMsg::HeaderToggled(id)),
    key: |id, text| Message::Collection(CollectionMsg::HeaderKeyChanged(id, text)),
    value: |id, text| Message::Collection(CollectionMsg::HeaderValueChanged(id, text)),
    remove: |id| Message::Collection(CollectionMsg::HeaderRemoved(id)),
    append: |field, text| Message::Collection(CollectionMsg::HeaderAppended(field, text)),
    paste: |message| message,
};

fn headers<'a>(page: &'a CollectionPageState, t: &'a Tokens) -> Element<'a, Message> {
    if let Some(content) = &page.headers_bulk {
        return container(bulk::bulk_panel(
            content,
            |action| Message::Collection(CollectionMsg::HeadersBulkEdited(action)),
            Message::Collection(CollectionMsg::HeadersBulkToggle),
        ))
        .padding(SPACE_LG)
        .height(Length::Fill)
        .into();
    }
    let rows = page
        .draft
        .headers
        .iter()
        .map(|h| KvRow {
            id: h.id.as_str(),
            enabled: h.enabled,
            key: h.key.as_str(),
            value: h.value.as_str(),
            suffix: None,
            value_override: None,
            detail: None,
            key_completion: None,
            value_completion: None,
        })
        .collect();
    let active = page.active_headers();
    let toolbar = row![
        column![
            text("Collection headers")
                .size(TEXT_MD)
                .font(ui_font_medium())
                .color(t.text),
            text("Sent with every request in this collection. A request header with the same name takes precedence.")
                .size(TEXT_SM)
                .color(t.text_muted),
        ]
        .spacing(2.0)
        .width(Length::Fill),
        text(format!(
            "{active} active header{}",
            if active == 1 { "" } else { "s" }
        ))
        .size(TEXT_CAPTION)
        .color(t.text_muted),
        button::button(t, "Bulk edit", Variant::Ghost, Size::Compact)
            .on_press(Message::Collection(CollectionMsg::HeadersBulkToggle)),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center)
    .padding(Padding {
        left: SPACE_LG,
        right: SPACE_LG,
        top: SPACE_LG,
        bottom: SPACE_MD,
    });
    let table = kv_table(
        t,
        rows,
        HEADER_ACTIONS,
        "Add header",
        Some("No collection headers yet. Add one above to send it with every request in this collection."),
    );
    column![
        toolbar,
        scroll::vertical(
            t,
            container(table).padding(Padding {
                left: SPACE_LG,
                right: SPACE_LG,
                bottom: SPACE_LG,
                ..Padding::ZERO
            })
        )
        .height(Length::Fill),
    ]
    .height(Length::Fill)
    .into()
}

fn var_actions(part: CollectionVarsPart) -> VarActions {
    VarActions {
        add: Message::Collection(CollectionMsg::VarAdded(part)),
        remove: Rc::new(move |row| Message::Collection(CollectionMsg::VarRemoved(part, row))),
        toggle: Rc::new(move |row| Message::Collection(CollectionMsg::VarToggled(part, row))),
        key: Rc::new(move |row, key| {
            Message::Collection(CollectionMsg::VarKeyChanged(part, row, key))
        }),
        value: Rc::new(move |row, value| {
            Message::Collection(CollectionMsg::VarValueChanged(part, row, value))
        }),
        kind: Rc::new(move |row, kind| {
            Message::Collection(CollectionMsg::VarKindChanged(part, row, kind))
        }),
        secret: Rc::new(move |row| Message::Collection(CollectionMsg::VarSecretToggled(part, row))),
        description: Rc::new(move |row, description| {
            Message::Collection(CollectionMsg::VarDescriptionChanged(part, row, description))
        }),
    }
}

fn vars<'a>(page: &'a CollectionPageState, state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let revealed = &state.chrome.revealed_variables;
    let pre = variables_table(
        t,
        &page.variables,
        &var_actions(CollectionVarsPart::PreRequest),
        revealed,
        false,
        None,
        "Add variable",
    );
    let post = variables_table(
        t,
        &page.draft.response_vars,
        &var_actions(CollectionVarsPart::PostResponse),
        revealed,
        false,
        None,
        "Add variable",
    );
    let content = column![
        column![
            text("Pre Request")
                .size(TEXT_MD)
                .font(ui_font_medium())
                .color(t.text),
            text("Available to every request in the collection as {{name}} variables.")
                .size(TEXT_SM)
                .color(t.text_muted),
            Space::new().height(SPACE_XS),
            pre,
        ]
        .spacing(SPACE_XS),
        column![
            text("Post Response")
                .size(TEXT_MD)
                .font(ui_font_medium())
                .color(t.text),
            text("Variables stored for post-response workflows in this collection.")
                .size(TEXT_SM)
                .color(t.text_muted),
            Space::new().height(SPACE_XS),
            post,
        ]
        .spacing(SPACE_XS),
    ]
    .spacing(SPACE_2XL)
    .padding(SPACE_LG)
    .width(Length::Fill);
    scroll::vertical(t, content).height(Length::Fill).into()
}

fn editor<'a>(
    t: &'a Tokens,
    content: &'a text_editor::Content,
    on_action: impl Fn(text_editor::Action) -> Message + 'a,
) -> Element<'a, Message> {
    let widget = text_editor(content)
        .on_action(on_action)
        .font(mono())
        .size(TEXT_SM)
        .height(Length::Fill)
        .padding(SPACE_MD)
        .style(move |_, status| text_editor::Style {
            background: Background::Color(t.surface),
            border: Border {
                color: field::field_border(
                    t,
                    crate::ui::components::Surface::Canvas,
                    !matches!(status, text_editor::Status::Active | text_editor::Status::Disabled),
                ),
                width: HAIRLINE,
                radius: RADIUS_SM.into(),
            },
            placeholder: t.text_subtle,
            value: t.text,
            selection: field::selection(t),
        });
    container(widget).height(SCRIPT_HEIGHT).into()
}

fn editor_section<'a>(
    t: &'a Tokens,
    title: &'static str,
    hint: &'static str,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    column![
        text(title)
            .size(TEXT_MD)
            .font(ui_font_medium())
            .color(t.text),
        text(hint).size(TEXT_SM).color(t.text_muted),
        Space::new().height(SPACE_XS),
        content,
    ]
    .spacing(SPACE_XS)
    .into()
}

fn script<'a>(page: &'a CollectionPageState, t: &'a Tokens) -> Element<'a, Message> {
    let flow_hint = match page.draft.script_flow {
        ScriptFlow::Sandwich => {
            "Collection pre, then folder and request pre; request post and tests, then folder and collection post and tests."
        }
        ScriptFlow::Sequential => {
            "Collection, then folders, then the request for pre-request, post-response and test scripts separately."
        }
    };
    let flow = row![
        column![
            text("Script flow")
                .size(TEXT_MD)
                .font(ui_font_medium())
                .color(t.text),
            text(flow_hint).size(TEXT_SM).color(t.text_muted),
        ]
        .spacing(SPACE_XS)
        .width(Length::Fill),
        pick_list(
            ScriptFlow::ALL,
            Some(page.draft.script_flow),
            |flow| Message::Collection(CollectionMsg::ScriptFlowChanged(flow)),
        )
        .text_size(TEXT_SM)
        .padding([5, 10])
        .style(styles::pick_list)
        .width(160),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    let content = column![
        flow,
        editor_section(
            t,
            "Pre Request",
            "Runs before every request in this collection, after global scripts and before folder and request pre-request scripts.",
            editor(t, &page.pre_request_editor, |action| {
                Message::Collection(CollectionMsg::PreRequestEdited(action))
            }),
        ),
        editor_section(
            t,
            "Post Response",
            "Runs after every response in this collection, ordered by the script flow relative to folder and request post-response scripts.",
            editor(t, &page.post_response_editor, |action| {
                Message::Collection(CollectionMsg::PostResponseEdited(action))
            }),
        ),
    ]
    .spacing(SPACE_XL)
    .padding(SPACE_LG)
    .width(Length::Fill);
    scroll::vertical(t, content).height(Length::Fill).into()
}

fn tests<'a>(page: &'a CollectionPageState, t: &'a Tokens) -> Element<'a, Message> {
    let content = column![editor_section(
        t,
        "Collection tests",
        "Runs after every response in this collection, ordered by the script flow alongside folder and request tests. Use test(name, condition).",
        editor(t, &page.tests_editor, |action| {
            Message::Collection(CollectionMsg::TestsEdited(action))
        }),
    )]
    .padding(SPACE_LG)
    .width(Length::Fill);
    scroll::vertical(t, content).height(Length::Fill).into()
}

fn path_input<'a>(
    t: &'a Tokens,
    placeholder: &'static str,
    value: &'a str,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    text_input(placeholder, value)
        .on_input(on_input)
        .size(TEXT_SM)
        .padding([6, 10])
        .width(Length::Fill)
        .style(move |_, status| field::field(t, status))
        .into()
}

fn row_checkbox<'a>(t: &'a Tokens, on: bool, toggle: Message) -> Element<'a, Message> {
    container(
        checkbox(on)
            .on_toggle(move |_| toggle.clone())
            .size(CHECKBOX)
            .spacing(0)
            .style(move |_, status| checkbox_style(t, status)),
    )
    .center_y(CONTROL_MD)
    .into()
}

fn checkbox_style(t: &Tokens, status: iced::widget::checkbox::Status) -> iced::widget::checkbox::Style {
    use iced::widget::checkbox::Status;
    let checked = matches!(
        status,
        Status::Active { is_checked: true }
            | Status::Hovered { is_checked: true }
            | Status::Disabled { is_checked: true }
    );
    iced::widget::checkbox::Style {
        background: Background::Color(if checked { t.accent_fill } else { t.surface }),
        icon_color: t.on_accent,
        border: Border {
            color: if checked { t.accent_fill } else { t.border_strong },
            width: if checked { 0.0 } else { HAIRLINE },
            radius: 4.0.into(),
        },
        text_color: None,
    }
}

fn small_heading<'a>(t: &'a Tokens, title: &'static str, description: &'static str) -> Element<'a, Message> {
    column![
        text(title).size(TEXT_MD).font(ui_font_medium()).color(t.text),
        text(description).size(TEXT_SM).color(t.text_muted),
    ]
    .spacing(2.0)
    .into()
}

fn add_button<'a>(t: &'a Tokens, label: &'static str, message: Message) -> Element<'a, Message> {
    button::button_with_icon(t, icons::plus(), label, Variant::Ghost, Size::Compact)
        .on_press(message)
        .into()
}

fn protobuf<'a>(page: &'a CollectionPageState, t: &'a Tokens) -> Element<'a, Message> {
    let proto = &page.draft.protobuf;
    let mut proto_list = column![].spacing(ROW_GAP);
    for (index, path) in proto.proto_files.iter().enumerate() {
        let remove = icon_button(t, icons::trash().size(TEXT_SM), IconSize::Small)
            .on_press(Message::Collection(CollectionMsg::ProtoFileRemoved(index)));
        proto_list = proto_list.push(
            row![
                path_input(
                    t,
                    "path/to/service.proto",
                    path,
                    move |v| Message::Collection(CollectionMsg::ProtoFileChanged(index, v)),
                ),
                remove,
            ]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center),
        );
    }
    if proto.proto_files.is_empty() {
        proto_list = proto_list.push(
            text("No proto files added yet.")
                .size(TEXT_SM)
                .color(t.text_subtle),
        );
    }

    let mut import_list = column![].spacing(ROW_GAP);
    for (index, import) in proto.import_paths.iter().enumerate() {
        let remove = icon_button(t, icons::trash().size(TEXT_SM), IconSize::Small)
            .on_press(Message::Collection(CollectionMsg::ImportPathRemoved(index)));
        import_list = import_list.push(
            row![
                row_checkbox(
                    t,
                    import.enabled,
                    Message::Collection(CollectionMsg::ImportPathToggled(index)),
                ),
                path_input(
                    t,
                    "path/to/imports",
                    &import.path,
                    move |v| Message::Collection(CollectionMsg::ImportPathChanged(index, v)),
                ),
                remove,
            ]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center),
        );
    }
    if proto.import_paths.is_empty() {
        import_list = import_list.push(
            text("No import paths added yet.")
                .size(TEXT_SM)
                .color(t.text_subtle),
        );
    }

    let content = column![
        small_heading(
            t,
            "Proto files",
            "Paths to .proto files used by gRPC requests in this collection.",
        ),
        proto_list,
        add_button(
            t,
            "Add proto file",
            Message::Collection(CollectionMsg::ProtoFileAdded),
        ),
        Space::new().height(SPACE_MD),
        small_heading(
            t,
            "Import paths",
            "Directories that resolve import statements inside the proto files.",
        ),
        import_list,
        add_button(
            t,
            "Add import path",
            Message::Collection(CollectionMsg::ImportPathAdded),
        ),
        Space::new().height(SPACE_MD),
        text("Proto files and import paths are saved with the collection. gRPC request execution isn't part of this build yet.")
            .size(TEXT_CAPTION)
            .color(t.text_subtle),
    ]
    .spacing(SPACE_MD)
    .width(Length::Fill)
    .max_width(CONTENT_WIDTH)
    .padding(SPACE_XL);
    scroll::vertical(t, content).height(Length::Fill).into()
}
