//! The GraphQL body pane: operation name, schema explorer/query builder and
//! schema-aware completion over the query editor.

use std::collections::BTreeMap;

use iced::widget::{Space, checkbox, column, container, row};
use iced::{Alignment, Background, Border, Element, Length, Padding};

use crate::message::{Message, RequestMsg};
use crate::state::tabs::RequestTabState;
use crate::ui::components::button::{self, Size, Variant};
use crate::ui::components::icon_button::{IconSize, icon_button};
use crate::ui::components::menu::{self, Align};
use crate::ui::components::scroll;
use crate::ui::components::{Surface, field, tooltip};
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_SM, HAIRLINE, mono, RADIUS_XS, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_XS, TEXT_CAPTION,
    TEXT_SM, Tokens, ui_font_medium, line,
};
use crate::ui::widgets::font::{text, text_input};
use rustman_core::graphql::{
    CompletionCandidate, FieldSelection, GraphQlOperation, GraphQlSchema, SchemaField,
    build_query, is_selected,
};

/// Width of the schema explorer column.
const EXPLORER_WIDTH: f32 = 292.0;
/// Width of the completion popup.
const COMPLETION_WIDTH: f32 = 420.0;
/// How deep the explorer renders nested selections, guarding recursive types.
const MAX_EXPLORER_DEPTH: usize = 8;
const CHECKBOX: f32 = 13.0;

pub fn view(tab: &RequestTabState) -> Element<'_, Message> {
    let t = crate::ui::theme::Palette::tokens();

    let query_editor: Element<'_, Message> = tab
        .body_editor
        .view()
        .map(|m| Message::Request(RequestMsg::BodyEdited(m)));
    let query_editor = wrap_completion(tab, query_editor, t);

    let variables: Element<'_, Message> = tab
        .graphql_variables_editor
        .view()
        .map(|m| Message::Request(RequestMsg::GraphQLVariablesEdited(m)));

    let editors = column![
        pane_label("Query"),
        container(query_editor)
            .height(Length::FillPortion(3))
            .width(Length::Fill),
        pane_label("Variables"),
        container(variables)
            .height(Length::FillPortion(2))
            .width(Length::Fill),
    ]
    .spacing(0)
    .width(Length::Fill)
    .height(Length::Fill);

    let mut body = column![toolbar(tab, t)];
    if let Some(error) = tab.graphql.error.as_deref() {
        body = body.push(error_bar(error, t));
    }
    body.push(
        row![
            editors,
            crate::ui::components::vhairline(t),
            container(explorer(tab, t)).width(Length::Fixed(EXPLORER_WIDTH)),
        ]
        .height(Length::Fill)
        .width(Length::Fill),
    )
    .spacing(0)
    .height(Length::Fill)
    .width(Length::Fill)
    .into()
}

fn toolbar<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let operation = text_input("Operation name (optional)", &tab.graphql_operation)
        .on_input(|v| Message::Request(RequestMsg::GraphQlOperationChanged(v)))
        .size(TEXT_SM)
        .padding([SPACE_XS + 1.0, SPACE_MD])
        .width(Length::Fixed(220.0))
        .style(move |_, status| field::field_on(t, status, Surface::Canvas));

    let label = if tab.graphql.loading {
        "Introspecting…"
    } else if tab.graphql.schema.is_some() {
        "Refresh"
    } else {
        "Introspect"
    };
    let introspect = button::button_with_icon(
        t,
        icons::refresh(),
        label,
        Variant::Secondary,
        Size::Compact,
    );
    let introspect = if tab.graphql.loading {
        introspect
    } else {
        introspect.on_press(Message::Request(RequestMsg::GraphQlIntrospect))
    };

    container(
        row![
            text("Operation")
                .size(TEXT_CAPTION)
                .color(t.text_muted),
            operation,
            Space::new().width(Length::Fill),
            tooltip(
                t,
                introspect,
                "Fetch the schema from the request URL",
                None,
            ),
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center)
        .padding([SPACE_XS, SPACE_MD]),
    )
    .style(move |_| container::Style {
        background: Some(Background::Color(t.canvas)),
        border: Border {
            color: t.border,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..Default::default()
    })
    .width(Length::Fill)
    .into()
}

fn error_bar<'a>(error: &'a str, t: &'a Tokens) -> Element<'a, Message> {
    container(
        row![
            icons::alert_triangle().size(12).color(t.status.error),
            text("Introspection failed")
                .size(TEXT_CAPTION)
                .font(ui_font_medium())
                .color(t.status.error),
            text(error).size(TEXT_CAPTION).color(t.text_muted),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .style(move |_| container::Style {
        background: Some(Background::Color(t.error_soft)),
        border: Border {
            color: t.border,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..Default::default()
    })
    .padding([5, 10])
    .width(Length::Fill)
    .into()
}

/// Section header above a split pane (Query / Variables).
fn pane_label(label: &'static str) -> Element<'static, Message> {
    let t = crate::ui::theme::Palette::tokens();
    container(
        text(label)
            .size(TEXT_CAPTION)
            .color(t.text_muted),
    )
    .style(move |_| container::Style {
        background: Some(Background::Color(t.canvas)),
        ..Default::default()
    })
    .padding(Padding {
        top: 3.0,
        right: 8.0,
        bottom: 3.0,
        left: 8.0,
    })
    .width(Length::Fill)
    .into()
}

fn explorer<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let header = container(
        row![
            icons::braces().size(12).color(t.text_muted),
            text("Schema")
                .size(TEXT_CAPTION)
                .font(ui_font_medium())
                .color(t.text_muted),
        ]
        .spacing(SPACE_XS)
        .align_y(Alignment::Center)
        .padding([5, 8]),
    )
    .style(move |_| container::Style {
        background: Some(Background::Color(t.surface)),
        border: Border {
            color: t.border,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..Default::default()
    })
    .width(Length::Fill);

    let Some(schema) = tab.graphql.schema.as_ref() else {
        let hint = if tab.graphql.loading {
            "Introspecting the endpoint…"
        } else {
            "Introspect the endpoint to browse its schema and build queries."
        };
        return container(
            column![
                header,
                container(
                    text(hint)
                        .size(TEXT_CAPTION)
                        .line_height(line(18.0))
                        .color(t.text_muted),
                )
                .padding([SPACE_LG, SPACE_MD]),
            ]
            .height(Length::Fill),
        )
        .height(Length::Fill)
        .into();
    };

    let operation = tab.graphql.operation;
    let operation_tabs = row![
        operation_tab(
            t,
            GraphQlOperation::Query,
            operation == GraphQlOperation::Query,
            !schema.query_fields().is_empty(),
        ),
        operation_tab(
            t,
            GraphQlOperation::Mutation,
            operation == GraphQlOperation::Mutation,
            !schema.mutation_fields().is_empty(),
        ),
    ]
    .spacing(SPACE_XS)
    .padding([SPACE_XS, SPACE_MD]);

    let built = build_query(
        schema,
        operation,
        tab.graphql.selection(operation),
        &tab.graphql_operation,
    )
    .is_some();
    let insert = button::button(t, "Insert", Variant::Secondary, Size::Compact);
    let replace = button::button(t, "Replace", Variant::Secondary, Size::Compact);
    let (insert, replace) = if built {
        (
            insert.on_press(Message::Request(RequestMsg::GraphQlBuilderInsert)),
            replace.on_press(Message::Request(RequestMsg::GraphQlBuilderReplace)),
        )
    } else {
        (insert, replace)
    };
    let actions = row![
        text("Query builder")
            .size(TEXT_CAPTION)
            .color(t.text_subtle),
        Space::new().width(Length::Fill),
        insert,
        replace,
    ]
    .spacing(SPACE_XS)
    .align_y(Alignment::Center)
    .padding([SPACE_XS, SPACE_MD]);

    let fields = schema.root_fields(operation);
    let rows: Vec<Element<'a, Message>> = if fields.is_empty() {
        vec![
            container(
                text("This schema has no fields for this operation.")
                    .size(TEXT_CAPTION)
                    .color(t.text_muted),
            )
            .padding([SPACE_MD, SPACE_MD])
            .into(),
        ]
    } else {
        let selection = tab.graphql.selection(operation);
        let mut rows = Vec::new();
        let parent = Vec::new();
        for field in fields {
            field_rows(
                tab,
                schema,
                operation,
                selection,
                field,
                &parent,
                0,
                t,
                &mut rows,
            );
        }
        rows
    };

    container(
        column![
            header,
            operation_tabs,
            actions,
            hairline(t),
            scroll::vertical(t, column(rows).spacing(0).padding([SPACE_XS, 0.0]))
                .height(Length::Fill),
        ]
        .height(Length::Fill),
    )
    .height(Length::Fill)
    .into()
}

fn operation_tab<'a>(
    t: &'a Tokens,
    operation: GraphQlOperation,
    active: bool,
    has_fields: bool,
) -> Element<'a, Message> {
    let color = if active { t.accent_text } else if has_fields { t.text_muted } else { t.text_subtle };
    let content = container(
        text(operation.label())
            .size(TEXT_SM)
            .font(ui_font_medium())
            .color(color),
    )
    .center_y(Length::Fill);
    iced::widget::button(content)
        .on_press(Message::Request(RequestMsg::GraphQlBuilderOperationSelected(operation)))
        .height(CONTROL_SM)
        .padding(Padding {
            left: SPACE_MD,
            right: SPACE_MD,
            ..Padding::ZERO
        })
        .style(move |_, status| {
            use iced::widget::button::Status;
            let hovered = matches!(status, Status::Hovered | Status::Pressed);
            iced::widget::button::Style {
                background: if active {
                    Some(Background::Color(t.accent_soft))
                } else if hovered {
                    Some(Background::Color(t.hover))
                } else {
                    None
                },
                text_color: color,
                border: Border {
                    radius: RADIUS_SM.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .into()
}

#[allow(clippy::too_many_arguments)]
fn field_rows<'a>(
    tab: &'a RequestTabState,
    schema: &'a GraphQlSchema,
    operation: GraphQlOperation,
    selection: &'a BTreeMap<String, FieldSelection>,
    field: &'a SchemaField,
    parent: &[String],
    depth: usize,
    t: &'a Tokens,
    out: &mut Vec<Element<'a, Message>>,
) {
    let mut path = parent.to_vec();
    path.push(field.name.clone());
    let path_refs: Vec<&str> = path.iter().map(String::as_str).collect();
    let selected = is_selected(selection, &path_refs);
    let children = schema.selectable_fields(&field.type_ref);
    let expandable = !children.is_empty() && depth < MAX_EXPLORER_DEPTH;
    let expanded = expandable && tab.graphql.is_expanded(operation, &path_refs);

    let disclosure: Element<'a, Message> = if expandable {
        let icon = if expanded {
            icons::chevron_down()
        } else {
            icons::chevron_right()
        };
        icon_button(t, icon, IconSize::Small)
            .on_press(Message::Request(RequestMsg::GraphQlBuilderNodeToggled(
                operation,
                path.clone(),
            )))
            .into()
    } else {
        Space::new().width(CONTROL_SM).into()
    };

    let toggle_path = path.clone();
    let check = checkbox(selected)
        .on_toggle(move |_| {
            Message::Request(RequestMsg::GraphQlBuilderFieldToggled(
                operation,
                toggle_path.clone(),
            ))
        })
        .size(CHECKBOX)
        .spacing(0)
        .style(move |_, status| checkbox_style(t, status));

    let name = text(field.name.as_str())
        .size(TEXT_CAPTION)
        .font(mono())
        .color(if selected { t.text } else { t.text_muted });
    let name: Element<'a, Message> = match field.description.as_deref().map(str::trim) {
        Some(description) if !description.is_empty() => {
            tooltip(t, name, truncate(description, 200), None)
        }
        _ => name.into(),
    };
    let type_label = text(field.type_ref.to_string())
        .size(10.0)
        .font(mono())
        .color(t.text_subtle);

    let indent = SPACE_MD + (depth as f32) * SPACE_LG;
    let row = container(
        row![
            Space::new().width(Length::Fixed(indent)),
            disclosure,
            check,
            name,
            Space::new().width(Length::Fill),
            type_label,
        ]
        .spacing(SPACE_XS)
        .align_y(Alignment::Center)
        .padding(Padding {
            top: 3.0,
            bottom: 3.0,
            right: SPACE_MD,
            left: 0.0,
        }),
    )
    .width(Length::Fill);
    out.push(row.into());

    if expanded {
        for child in children {
            field_rows(
                tab, schema, operation, selection, child, &path, depth + 1, t, out,
            );
        }
    }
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
            radius: RADIUS_XS.into(),
        },
        text_color: None,
    }
}

fn wrap_completion<'a>(
    tab: &'a RequestTabState,
    anchor: Element<'a, Message>,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let Some(completion) = tab.graphql.completion.as_ref() else {
        return anchor;
    };
    let panel = completion_panel(completion, t);
    menu::popover(
        anchor,
        Some(panel),
        Align::Start,
        Message::Request(RequestMsg::GraphQlCompletionDismissed),
    )
}

fn completion_panel<'a>(
    completion: &'a crate::state::graphql::GraphQlCompletion,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let selected = completion
        .selected
        .min(completion.candidates.len().saturating_sub(1));
    let mut list = column![].width(Length::Fill);
    for (index, candidate) in completion.candidates.iter().enumerate() {
        list = list.push(candidate_row(t, candidate, index, index == selected));
    }
    list = list.push(
        container(
            text("↑↓ move · Tab insert · Esc close")
                .size(TEXT_CAPTION)
                .color(t.on_raised.text_muted),
        )
        .padding(Padding {
            left: SPACE_MD,
            right: SPACE_MD,
            top: SPACE_XS,
            bottom: SPACE_XS,
        }),
    );
    let list = scroll::vertical(t, list).width(Length::Fill);
    container(list)
        .width(COMPLETION_WIDTH)
        .max_height(280.0)
        .padding(Padding {
            top: SPACE_XS,
            bottom: SPACE_XS,
            ..Padding::ZERO
        })
        .style(move |_| menu::panel_style(t))
        .into()
}

fn candidate_row<'a>(
    t: &'a Tokens,
    candidate: &'a CompletionCandidate,
    index: usize,
    selected: bool,
) -> Element<'a, Message> {
    let mut content = column![
        row![
            text(candidate.name.as_str())
                .size(TEXT_SM)
                .font(mono())
                .color(t.text),
            Space::new().width(Length::Fill),
            text(candidate.detail.as_str())
                .size(TEXT_CAPTION)
                .font(mono())
                .color(t.on_raised.text_muted),
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center),
    ]
    .spacing(2.0);
    if let Some(description) = candidate.description.as_deref().map(str::trim)
        && !description.is_empty()
    {
        content = content.push(
            text(truncate(description, 120))
                .size(TEXT_CAPTION)
                .color(t.on_raised.text_muted),
        );
    }
    iced::widget::button(content)
        .on_press(Message::Request(RequestMsg::GraphQlCompletionAccepted(index)))
        .width(Length::Fill)
        .padding(Padding {
            top: SPACE_XS,
            bottom: SPACE_XS,
            left: SPACE_MD,
            right: SPACE_MD,
        })
        .style(move |_, status| {
            use iced::widget::button::Status;
            let background = if selected {
                Background::Color(t.on_raised.selected)
            } else if matches!(status, Status::Hovered | Status::Pressed) {
                Background::Color(t.on_raised.hover)
            } else {
                Background::Color(iced::Color::TRANSPARENT)
            };
            iced::widget::button::Style {
                background: Some(background),
                text_color: t.text,
                border: Border {
                    radius: RADIUS_SM.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .into()
}

fn hairline<'a>(t: &'a Tokens) -> Element<'a, Message> {
    container(Space::new().width(Length::Fill).height(HAIRLINE))
        .style(move |_| container::Style {
            background: Some(Background::Color(t.border)),
            ..Default::default()
        })
        .into()
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::request::BodyType;
    use crate::message::RequestTab;
    use crate::state::graphql::GraphQlCompletion;
    use crate::test_support::graphql_schema;
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::{Id, Operation};
    use iced::{Pixels, Rectangle};
    use iced_runtime::user_interface::{Cache, UserInterface};
    use rustman_core::graphql::{CompletionCandidate, GraphQlOperation};

    #[derive(Default)]
    struct Texts(Vec<String>);

    impl Operation for Texts {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn text(&mut self, _id: Option<&Id>, _bounds: Rectangle, text: &str) {
            self.0.push(text.to_owned());
        }
    }

    fn element_texts(element: Element<'_, Message>) -> Vec<String> {
        let mut renderer = iced::futures::executor::block_on(
            <iced::Renderer as Headless>::new(
                crate::ui::theme::ui_font(),
                Pixels(16.0),
                Some("tiny-skia"),
            ),
        )
        .expect("software renderer");
        let mut ui = UserInterface::build(
            element,
            iced::Size::new(900.0, 700.0),
            Cache::default(),
            &mut renderer,
        );
        let mut texts = Texts::default();
        ui.operate(&renderer, &mut texts);
        texts.0
    }

    fn rendered_texts(tab: &RequestTabState) -> Vec<String> {
        element_texts(view(tab))
    }

    fn tab() -> RequestTabState {
        let mut tab = RequestTabState::new();
        tab.body_type = BodyType::GraphQL;
        tab.active_request_tab = RequestTab::Body;
        tab
    }

    fn has(texts: &[String], expected: &str) -> bool {
        texts.iter().any(|text| text == expected)
    }

    fn assert_has(texts: &[String], expected: &str) {
        assert!(
            has(texts, expected),
            "missing {expected:?} in {:?}",
            texts.join(" | ")
        );
    }

    #[test]
    fn the_pane_starts_with_the_operation_field_and_introspect_prompt() {
        let texts = rendered_texts(&tab());
        for expected in [
            "Operation",
            "Introspect",
            "Query",
            "Variables",
            "Schema",
            "Introspect the endpoint to browse its schema and build queries.",
        ] {
            assert_has(&texts, expected);
        }
        assert!(!has(&texts, "Query builder"), "no builder before a schema is loaded");
    }

    #[test]
    fn the_schema_explorer_lists_operations_fields_and_expands_nested_types() {
        let mut tab = tab();
        tab.graphql.set_schema(graphql_schema());
        tab.graphql.toggle_field(GraphQlOperation::Query, &["user", "name"]);

        let texts = rendered_texts(&tab);
        for expected in [
            "Refresh",
            "Query builder",
            "Insert",
            "Replace",
            "Query",
            "Mutation",
            "user",
            "User",
            "health",
            "String",
        ] {
            assert_has(&texts, expected);
        }
        assert!(!has(&texts, "friends"), "nested fields stay hidden until expanded");

        tab.graphql
            .toggle_expanded(GraphQlOperation::Query, &["user"]);
        let texts = rendered_texts(&tab);
        for expected in ["id", "ID!", "name", "friends", "[User!]"] {
            assert_has(&texts, expected);
        }

        tab.graphql
            .toggle_field(GraphQlOperation::Mutation, &["deleteUser"]);
        assert_eq!(tab.graphql.operation, GraphQlOperation::Mutation);
        let texts = rendered_texts(&tab);
        for expected in ["Mutation", "deleteUser", "Boolean"] {
            assert_has(&texts, expected);
        }
        assert!(!has(&texts, "health"), "the mutation view shows only mutation fields");
    }

    #[test]
    fn introspection_loading_and_error_states_render() {
        let mut tab = tab();
        tab.graphql.begin_introspection();
        let texts = rendered_texts(&tab);
        assert_has(&texts, "Introspecting…");
        assert_has(&texts, "Introspecting the endpoint…");

        tab.graphql
            .fail_introspection("Introspection is disabled".into());
        let texts = rendered_texts(&tab);
        assert_has(&texts, "Introspection failed");
        assert_has(&texts, "Introspection is disabled");

        tab.graphql.set_schema(graphql_schema());
        let texts = rendered_texts(&tab);
        assert_has(&texts, "Refresh");
        assert!(!has(&texts, "Introspection failed"));
    }

    #[test]
    fn the_completion_popup_renders_candidates_details_and_hints() {
        let completion = GraphQlCompletion {
            line: 1,
            col: 4,
            prefix: "na".into(),
            replace_chars: 2,
            candidates: vec![CompletionCandidate {
                name: "name".into(),
                detail: "String".into(),
                description: Some("Display name".into()),
            }],
            selected: 0,
        };
        let t = crate::ui::theme::Palette::tokens();
        let texts = element_texts(completion_panel(&completion, t));
        for expected in ["name", "String", "Display name", "↑↓ move · Tab insert · Esc close"] {
            assert_has(&texts, expected);
        }
    }
}
