//! The collection runner dialog: request picks, environment, iterations and
//! data file, run controls, live results and the selected request/response.

use iced::widget::{Space, checkbox, column, container, row};
use iced::{Alignment, Background, Border, Element, Length};

use crate::app::tree::collection_from_state;
use crate::app::AppState;
use crate::message::{Message, RunnerMsg};
use crate::state::runner::{
    ReportFormat, RunnerCollectionChoice, RunnerEnvChoice, RunnerPhase,
};
use crate::ui::components::button::{Size, Variant, button_on};
use crate::ui::components::icon_button::{IconSize, icon_button};
use crate::ui::components::menu::panel_style;
use crate::ui::components::{field, hairline, scroll, tooltip, Surface};
use crate::ui::icons;
use crate::ui::styles;
use crate::ui::theme::{
    CONTROL_MD, HAIRLINE, ICON_MD, LINE_MD, LINE_SM, mono, RADIUS_XS, SPACE_2XL, SPACE_LG,
    SPACE_MD, SPACE_XL, SPACE_XS, TEXT_CAPTION, TEXT_MD, TEXT_SM, Tokens,
    ui_font_medium, line,
};
use crate::ui::widgets::font::{pick_list, text, text_input};

use super::{label, note, panel, title};

const WIDTH: f32 = 1080.0;
const HEIGHT: f32 = 700.0;
const LIST_WIDTH: f32 = 310.0;
const CHECKBOX: f32 = 14.0;
const DETAIL_BODY_LIMIT: usize = 32 * 1024;
const COL_RESULT: f32 = 44.0;
const COL_ITER: f32 = 40.0;
const COL_METHOD: f32 = 48.0;
const COL_STATUS: f32 = 42.0;
const COL_TIME: f32 = 66.0;

pub(in crate::ui::layout) fn runner_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let runner = &state.runner;
    let active = runner.is_active();

    let (phase_label, phase_color) = match runner.phase {
        RunnerPhase::Idle => ("Ready", t.on_raised.text_muted),
        RunnerPhase::Running => ("Running", t.accent_text),
        RunnerPhase::Paused => ("Paused", t.on_raised.status.warning),
        RunnerPhase::Stopping => ("Stopping", t.on_raised.text_muted),
        RunnerPhase::Done if runner.cancelled => ("Stopped", t.on_raised.status.warning),
        RunnerPhase::Done if runner.outcomes.iter().any(|outcome| !outcome.passed) => {
            ("Finished with failures", t.on_raised.status.error)
        }
        RunnerPhase::Done => ("Finished", t.on_raised.status.success),
    };

    let header = column![
        row![
            icons::play().size(ICON_MD).color(t.accent_text),
            title(t, "Collection runner"),
            container(text(phase_label).size(TEXT_CAPTION).font(ui_font_medium()).color(phase_color))
                .padding([2.0, SPACE_MD])
                .style(move |_| container::Style {
                    background: Some(Background::Color(t.accent_soft)),
                    border: Border {
                        radius: RADIUS_XS.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            Space::new().width(Length::Fill),
            tooltip(
                t,
                icon_button(t, icons::close(), IconSize::Medium)
                    .on_press(runner_msg(RunnerMsg::Closed)),
                "Close",
                None,
            ),
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center),
        text("Choose requests, iterations, data and tags; results stream in as each request finishes.")
            .size(TEXT_SM)
            .line_height(line(LINE_SM))
            .color(t.on_raised.text_muted),
    ]
    .spacing(SPACE_XS);

    let collection_picker = collection_picker(state);
    let environment_picker = environment_picker(state);
    let iterations = text_field(t, "All", &runner.iterations)
        .on_input_maybe(
            (!active).then(|| |value: String| runner_msg(RunnerMsg::IterationsChanged(value))),
        )
        .width(76)
        .into();

    let data_file = data_file_controls(state, t, active);
    let first_row = row![
        labeled(t, "Collection", collection_picker),
        labeled(t, "Environment", environment_picker),
        labeled(t, "Iterations", iterations),
        container(data_file)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::End),
    ]
    .spacing(SPACE_LG)
    .align_y(Alignment::Start);

    let tags = text_field(t, "smoke, auth", &runner.tags)
        .on_input_maybe(
            (!active).then(|| |value: String| runner_msg(RunnerMsg::TagsChanged(value))),
        )
        .width(Length::Fill)
        .into();
    let exclude = text_field(t, "slow, wip", &runner.exclude_tags)
        .on_input_maybe(
            (!active).then(|| |value: String| runner_msg(RunnerMsg::ExcludeTagsChanged(value))),
        )
        .width(Length::Fill)
        .into();
    let execution = row![
        check(
            t,
            runner.parallel,
            (!active).then(|| runner_msg(RunnerMsg::ParallelToggled)),
        ),
        text("Parallel").size(TEXT_SM).color(t.on_raised.text_muted),
        text_field(t, "4", &runner.concurrency)
            .on_input_maybe(
                (!active).then(|| |value: String| runner_msg(RunnerMsg::ConcurrencyChanged(value))),
            )
            .width(64),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    let second_row = row![
        container(labeled(t, "Tags", tags)).width(Length::FillPortion(1)),
        container(labeled(t, "Exclude tags", exclude)).width(Length::FillPortion(1)),
        labeled(t, "Execution", execution.into()),
    ]
    .spacing(SPACE_LG)
    .align_y(Alignment::Start);

    let mut controls = column![first_row, second_row].spacing(SPACE_LG);
    if let Some(error) = &runner.error {
        controls = controls.push(note(error.as_str(), t.on_raised.status.error));
    }
    let controls = panel(t, controls).padding(SPACE_LG);

    let actions = action_row(state, t, active);
    let main = row![
        panel(
            t,
            column![
                row![
                    text("Requests").size(TEXT_MD).font(ui_font_medium()).color(t.text),
                    Space::new().width(Length::Fill),
                    text(format!(
                        "{} / {}",
                        runner.selected.len(),
                        requests_for(state).len()
                    ))
                    .size(TEXT_CAPTION)
                    .color(t.on_raised.text_muted),
                ]
                .align_y(Alignment::Center),
                request_list(state, t, active),
            ]
            .spacing(SPACE_MD)
            .height(Length::Fill),
        )
        .padding(SPACE_MD)
        .width(Length::Fixed(LIST_WIDTH))
        .height(Length::Fill),
        results_panel(state, t, active),
    ]
    .spacing(SPACE_LG)
    .height(Length::Fill);

    let body = column![header, controls, actions, main]
        .spacing(SPACE_LG)
        .height(Length::Fill);
    let card = container(body)
        .padding([SPACE_XL, SPACE_XL])
        .width(Length::Fill)
        .max_width(WIDTH)
        .height(Length::Fill)
        .max_height(HEIGHT)
        .style(move |_| panel_style(t));
    crate::ui::widgets::overlay::modal_layer(
        card,
        runner_msg(RunnerMsg::Closed),
        move |card| {
            container(card)
                .center(Length::Fill)
                .padding(SPACE_2XL)
                .style(move |_| container::Style {
                    background: Some(Background::Color(t.scrim)),
                    ..Default::default()
                })
                .into()
        },
    )
}

fn runner_msg(msg: RunnerMsg) -> Message {
    Message::Runner(msg)
}

fn text_field<'a>(
    t: &'a Tokens,
    placeholder: &'static str,
    value: &'a str,
) -> iced::widget::TextInput<'a, Message> {
    text_input(placeholder, value)
        .size(TEXT_SM)
        .padding([6, 10])
        .style(move |_, status| field::field_on(t, status, Surface::Raised))
}

fn labeled<'a>(
    t: &'a Tokens,
    caption: &'static str,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    column![label(t, caption), control]
        .spacing(SPACE_XS)
        .into()
}

fn check<'a>(t: &'a Tokens, on: bool, toggle: Option<Message>) -> Element<'a, Message> {
    let toggle = toggle.map(|message| move |_: bool| message.clone());
    container(
        checkbox(on)
            .on_toggle_maybe(toggle)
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
            radius: RADIUS_XS.into(),
        },
        text_color: None,
    }
}

fn collection_picker(state: &AppState) -> Element<'_, Message> {
    let choices: Vec<RunnerCollectionChoice> = state
        .collections
        .iter()
        .map(|c| RunnerCollectionChoice {
            id: c.id.clone(),
            name: c.name.clone(),
        })
        .collect();
    let selected = choices
        .iter()
        .find(|c| Some(&c.id) == state.runner.collection_id.as_ref())
        .cloned();
    pick_list(choices, selected, move |choice| {
        runner_msg(RunnerMsg::CollectionChanged(choice.id))
    })
    .text_size(TEXT_SM)
    .padding([5, 10])
    .style(styles::pick_list)
    .width(200)
    .into()
}

fn environment_picker(state: &AppState) -> Element<'_, Message> {
    let mut choices = vec![RunnerEnvChoice {
        id: None,
        name: "No environment".to_owned(),
    }];
    choices.extend(state.environments.iter().map(|env| RunnerEnvChoice {
        id: Some(env.id.clone()),
        name: env.name.clone(),
    }));
    let selected = choices
        .iter()
        .find(|c| c.id == state.runner.environment_id)
        .cloned();
    pick_list(choices, selected, move |choice| {
        runner_msg(RunnerMsg::EnvironmentChanged(choice.id))
    })
    .text_size(TEXT_SM)
    .padding([5, 10])
    .style(styles::pick_list)
    .width(170)
    .into()
}

fn data_file_controls<'a>(state: &'a AppState, t: &'a Tokens, active: bool) -> Element<'a, Message> {
    let runner = &state.runner;
    let file_name = runner
        .data_path
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned());
    let mut file_row = row![
        button_on(t, Surface::Raised, "Choose file…", Variant::Secondary, Size::Regular)
            .on_press_maybe((!active).then_some(runner_msg(RunnerMsg::PickDataFile))),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    if let Some(name) = &file_name {
        file_row = file_row.push(
            text(rustman_core::text::head_capped(name, 32).to_owned())
                .size(TEXT_SM)
                .color(t.on_raised.text_muted),
        );
        if !runner.data_rows.is_empty() {
            file_row = file_row.push(
                text(format!("{} rows", runner.data_rows.len()))
                    .size(TEXT_CAPTION)
                    .color(t.on_raised.text_muted),
            );
        }
        file_row = file_row.push(
            button_on(t, Surface::Raised, "Clear", Variant::Ghost, Size::Compact)
                .on_press_maybe((!active).then_some(runner_msg(RunnerMsg::DataFileCleared))),
        );
    } else if runner.data_error.is_none() {
        file_row = file_row.push(
            text("No data file")
                .size(TEXT_CAPTION)
                .color(t.on_raised.text_muted),
        );
    }
    let mut block = column![label(t, "Data file"), file_row].spacing(SPACE_XS);
    if let Some(error) = &runner.data_error {
        block = block.push(
            text(error.as_str())
                .size(TEXT_CAPTION)
                .color(t.on_raised.status.error),
        );
    }
    block.into()
}

fn action_row<'a>(state: &'a AppState, t: &'a Tokens, active: bool) -> Element<'a, Message> {
    let runner = &state.runner;
    let mut buttons = row![].spacing(SPACE_MD).align_y(Alignment::Center);
    match runner.phase {
        RunnerPhase::Running => {
            buttons = buttons
                .push(
                    button_on(t, Surface::Raised, "Pause", Variant::Secondary, Size::Large)
                        .on_press(runner_msg(RunnerMsg::Pause)),
                )
                .push(
                    button_on(t, Surface::Raised, "Stop", Variant::Danger, Size::Large)
                        .on_press(runner_msg(RunnerMsg::Stop)),
                );
        }
        RunnerPhase::Paused => {
            buttons = buttons
                .push(
                    button_on(t, Surface::Raised, "Resume", Variant::Primary, Size::Large)
                        .on_press(runner_msg(RunnerMsg::Resume)),
                )
                .push(
                    button_on(t, Surface::Raised, "Stop", Variant::Danger, Size::Large)
                        .on_press(runner_msg(RunnerMsg::Stop)),
                );
        }
        RunnerPhase::Stopping => {
            buttons = buttons.push(
                button_on(t, Surface::Raised, "Stopping…", Variant::Secondary, Size::Large)
                    .on_press_maybe(None::<Message>),
            );
        }
        RunnerPhase::Idle | RunnerPhase::Done => {
            buttons = buttons.push(
                button_on(t, Surface::Raised, "Run", Variant::Primary, Size::Large)
                    .on_press_maybe((!active).then_some(runner_msg(RunnerMsg::Run))),
            );
        }
    }

    let progress = match runner.phase {
        RunnerPhase::Running | RunnerPhase::Paused | RunnerPhase::Stopping => {
            let total = runner.planned_total.max(runner.outcomes.len());
            let suffix = if runner.phase == RunnerPhase::Paused {
                " · paused"
            } else if runner.phase == RunnerPhase::Stopping {
                " · stopping"
            } else {
                ""
            };
            format!("{} / {total} complete{suffix}", runner.outcomes.len())
        }
        RunnerPhase::Done => match &runner.report {
            Some(report) => {
                let cancelled = if report.cancelled { " · stopped" } else { "" };
                format!(
                    "{} passed · {} failed · {} skipped{cancelled}",
                    report.passed(),
                    report.failed(),
                    report.skipped()
                )
            }
            None => String::new(),
        },
        RunnerPhase::Idle => String::new(),
    };

    let mut row = row![buttons]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center);
    if !progress.is_empty() {
        row = row.push(
            text(progress)
                .size(TEXT_SM)
                .color(t.on_raised.text_muted),
        );
    }
    row = row.push(Space::new().width(Length::Fill));
    if let Some(report) = &runner.report
        && !active
    {
        let _ = report;
        let mut saves = row![
            text("Save report")
                .size(TEXT_CAPTION)
                .color(t.on_raised.text_muted)
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center);
        for format in ReportFormat::ALL {
            saves = saves.push(
                button_on(
                    t,
                    Surface::Raised,
                    format!("Save {}", format.label()),
                    Variant::Secondary,
                    Size::Regular,
                )
                .on_press(runner_msg(RunnerMsg::SaveReport(format))),
            );
        }
        row = row.push(saves);
    }
    row.into()
}

fn requests_for(state: &AppState) -> Vec<rustman_core::domain::collection::SavedRequest> {
    let Some(collection) = state
        .runner
        .collection_id
        .as_deref()
        .and_then(|id| state.collections.iter().find(|c| c.id == id))
    else {
        return Vec::new();
    };
    collection_from_state(state, collection)
        .all_requests()
        .into_iter()
        .cloned()
        .collect()
}

fn request_list<'a>(state: &'a AppState, t: &'a Tokens, active: bool) -> Element<'a, Message> {
    let requests = requests_for(state);
    if requests.is_empty() {
        return container(
            text(if state.collections.is_empty() {
                "No collections in this workspace."
            } else {
                "This collection has no requests."
            })
            .size(TEXT_SM)
            .color(t.on_raised.text_muted),
        )
        .center(Length::Fill)
        .into();
    }
    let mut list = column![].spacing(2.0);
    for request in requests {
        let selected = state.runner.selected.contains(&request.id);
        let toggle = (!active).then(|| runner_msg(RunnerMsg::RequestToggled(request.id.clone())));
        let row = row![
            check(t, selected, toggle),
            text(request.method.as_str())
                .size(TEXT_CAPTION)
                .font(mono())
                .color(t.on_raised.methods.for_method(request.method.as_str())),
            text(rustman_core::text::head_capped(&request.name, 64).to_owned())
                .size(TEXT_SM)
                .color(t.text),
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center);
        list = list.push(
            container(row)
                .width(Length::Fill)
                .padding([3.0, SPACE_XS])
                .style(move |_| container::Style {
                    background: selected.then_some(Background::Color(t.accent_soft)),
                    border: Border {
                        radius: RADIUS_XS.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
        );
    }
    scroll::vertical(t, list).height(Length::Fill).into()
}

fn results_panel<'a>(state: &'a AppState, t: &'a Tokens, active: bool) -> Element<'a, Message> {
    let runner = &state.runner;
    let outcomes = &runner.outcomes;
    let selected = runner
        .selected_outcome
        .and_then(|index| outcomes.get(index));

    let heading = row![
        text("Results").size(TEXT_MD).font(ui_font_medium()).color(t.text),
        Space::new().width(Length::Fill),
        text(format!("{} of {}", outcomes.len(), runner.planned_total.max(outcomes.len())))
            .size(TEXT_CAPTION)
            .color(t.on_raised.text_muted),
    ]
    .align_y(Alignment::Center);

    let empty_label = if active {
        "Waiting for the first request to finish…"
    } else if runner.report.is_some() {
        "This run produced no requests."
    } else {
        "No results yet. Pick requests above and press Run."
    };
    let results: Element<'_, Message> = if outcomes.is_empty() {
        container(
            text(empty_label)
                .size(TEXT_SM)
                .color(t.on_raised.text_muted),
        )
        .center(Length::Fill)
        .into()
    } else {
        let mut list = column![table_header(t)].spacing(2.0);
        for (index, outcome) in outcomes.iter().enumerate() {
            list = list.push(outcome_row(
                t,
                index,
                outcome,
                runner.selected_outcome == Some(index),
            ));
        }
        let height = if selected.is_some() {
            Length::Fixed(190.0)
        } else {
            Length::Fill
        };
        scroll::vertical(t, list).height(height).into()
    };

    let mut column = column![heading, results]
        .spacing(SPACE_MD)
        .height(Length::Fill);
    if let Some(outcome) = selected {
        column = column.push(hairline(t)).push(outcome_detail(t, outcome));
    }
    panel(t, column).padding(SPACE_MD).height(Length::Fill).into()
}

fn table_header<'a>(t: &'a Tokens) -> Element<'a, Message> {
    let caption = |label: &'static str| {
        text(label)
            .size(TEXT_CAPTION)
            .font(ui_font_medium())
            .color(t.on_raised.text_muted)
    };
    row![
        container(caption("RESULT")).width(Length::Fixed(COL_RESULT)),
        container(caption("#")).width(Length::Fixed(COL_ITER)),
        container(caption("METHOD")).width(Length::Fixed(COL_METHOD)),
        container(caption("REQUEST")).width(Length::Fill),
        container(caption("STATUS")).width(Length::Fixed(COL_STATUS)),
        container(caption("TIME")).width(Length::Fixed(COL_TIME)),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center)
    .into()
}

fn outcome_row<'a>(
    t: &'a Tokens,
    index: usize,
    outcome: &'a rustman_core::runner::RequestOutcome,
    selected: bool,
) -> Element<'a, Message> {
    let (result_label, result_color) = if outcome.skipped {
        ("SKIP", t.on_raised.status.warning)
    } else if outcome.passed {
        ("PASS", t.on_raised.status.success)
    } else {
        ("FAIL", t.on_raised.status.error)
    };
    let status_label = if outcome.skipped {
        "—".to_owned()
    } else if outcome.status == 0 {
        "ERR".to_owned()
    } else {
        outcome.status.to_string()
    };
    let status_color = if outcome.status == 0 {
        t.on_raised.status.error
    } else {
        t.status_color(outcome.status)
    };
    let content = row![
        container(
            text(result_label)
                .size(TEXT_CAPTION)
                .font(ui_font_medium())
                .color(result_color)
        )
        .width(Length::Fixed(COL_RESULT)),
        container(
            text(format!("#{}", outcome.iteration))
                .size(TEXT_CAPTION)
                .color(t.on_raised.text_muted)
        )
        .width(Length::Fixed(COL_ITER)),
        container(
            text(outcome.method.as_str())
                .size(TEXT_CAPTION)
                .font(mono())
                .color(t.on_raised.methods.for_method(outcome.method.as_str()))
        )
        .width(Length::Fixed(COL_METHOD)),
        container(
            text(rustman_core::text::head_capped(&outcome.name, 64).to_owned())
                .size(TEXT_SM)
                .color(t.text)
        )
        .width(Length::Fill),
        container(text(status_label).size(TEXT_CAPTION).color(status_color))
            .width(Length::Fixed(COL_STATUS)),
        container(
            text(format!("{} ms", outcome.duration_ms))
                .size(TEXT_CAPTION)
                .color(t.on_raised.text_muted)
        )
        .width(Length::Fixed(COL_TIME)),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center)
    .height(Length::Fill);
    iced::widget::button(container(content).center_y(Length::Fill))
        .on_press(runner_msg(RunnerMsg::OutcomeSelected(index)))
        .width(Length::Fill)
        .height(CONTROL_MD)
        .padding([0.0, SPACE_XS])
        .style(move |_, status| {
            use iced::widget::button::Status;
            let hovered = matches!(status, Status::Hovered | Status::Pressed);
            iced::widget::button::Style {
                background: if selected {
                    Some(Background::Color(t.accent_soft))
                } else if hovered {
                    Some(Background::Color(t.on_raised.hover))
                } else {
                    None
                },
                text_color: t.text,
                border: Border {
                    radius: RADIUS_XS.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .into()
}

fn outcome_detail<'a>(
    t: &'a Tokens,
    outcome: &'a rustman_core::runner::RequestOutcome,
) -> Element<'a, Message> {
    let (result_label, result_color) = if outcome.skipped {
        ("SKIPPED", t.on_raised.status.warning)
    } else if outcome.passed {
        ("PASSED", t.on_raised.status.success)
    } else {
        ("FAILED", t.on_raised.status.error)
    };
    let header = row![
        text(result_label)
            .size(TEXT_CAPTION)
            .font(ui_font_medium())
            .color(result_color),
        text(format!("#{}", outcome.iteration))
            .size(TEXT_CAPTION)
            .color(t.on_raised.text_muted),
        text(outcome.method.as_str())
            .size(TEXT_CAPTION)
            .font(mono())
            .color(t.on_raised.methods.for_method(outcome.method.as_str())),
        text(rustman_core::text::head_capped(&outcome.name, 64).to_owned())
            .size(TEXT_SM)
            .font(ui_font_medium())
            .color(t.text),
        Space::new().width(Length::Fill),
        if outcome.skipped {
            text("—".to_owned())
                .size(TEXT_CAPTION)
                .color(t.on_raised.text_muted)
        } else {
            text(format!(
                "{} · {} ms · {}",
                outcome.status,
                outcome.duration_ms,
                rustman_core::text::human_size(outcome.size)
            ))
            .size(TEXT_CAPTION)
            .color(if outcome.status == 0 {
                t.on_raised.status.error
            } else {
                t.status_color(outcome.status)
            })
        },
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);

    let mut content = column![].spacing(SPACE_MD).width(Length::Fill);
    if !outcome.iteration_data.is_empty() {
        let data = outcome
            .iteration_data
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join(", ");
        content = content.push(
            text(format!("Iteration data: {data}"))
                .size(TEXT_CAPTION)
                .color(t.on_raised.text_muted),
        );
    }
    if let Some(error) = &outcome.error {
        content = content.push(
            text(error.as_str())
                .size(TEXT_SM)
                .color(t.on_raised.status.error),
        );
    }
    if !outcome.tests.is_empty() {
        let mut tests = column![].spacing(2.0);
        for test in &outcome.tests {
            let (glyph, color) = if test.passed {
                (icons::check(), t.on_raised.status.success)
            } else {
                (icons::alert(), t.on_raised.status.error)
            };
            tests = tests.push(
                row![
                    glyph.size(TEXT_SM).color(color),
                    text(test.name.as_str()).size(TEXT_CAPTION).color(color),
                ]
                .spacing(SPACE_XS)
                .align_y(Alignment::Center),
            );
        }
        content = content.push(tests);
    }

    content = content.push(section_label(t, "Request"));
    let request = &outcome.request;
    content = content.push(mono_line(
        t,
        format!("{} {}", request.method.as_str(), outcome.url),
    ));
    let headers: Vec<String> = request
        .headers
        .iter()
        .filter(|header| header.enabled && !header.key.trim().is_empty())
        .map(|header| format!("{}: {}", header.key, header.value))
        .collect();
    if !headers.is_empty() {
        content = content.push(mono_block(t, headers.join("\n")));
    }
    if let Some(body) = request_body_text(request) {
        content = content.push(mono_block(
            t,
            rustman_core::text::head_capped(&body, DETAIL_BODY_LIMIT).to_owned(),
        ));
    }

    content = content.push(section_label(t, "Response"));
    match &outcome.response {
        Some(response) => {
            if response.status != 0 {
                content = content.push(mono_line(
                    t,
                    format!("{} {}", response.status, response.status_text),
                ));
            }
            if let Some(error) = &response.error {
                content = content.push(
                    text(error.as_str())
                        .size(TEXT_SM)
                        .color(t.on_raised.status.error),
                );
            }
            let mut response_headers: Vec<(&String, &String)> =
                response.headers.iter().collect();
            response_headers.sort_by(|a, b| a.0.cmp(b.0));
            if !response_headers.is_empty() {
                let text = response_headers
                    .iter()
                    .map(|(key, value)| format!("{key}: {value}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                content = content.push(mono_block(t, text));
            }
            let body = if response.is_binary {
                format!("Binary response ({} bytes)", response.body_size)
            } else if response.body.is_empty() {
                "(empty body)".to_owned()
            } else {
                rustman_core::text::head_capped(&response.body, DETAIL_BODY_LIMIT).to_owned()
            };
            content = content.push(mono_block(t, body));
        }
        None => {
            content = content.push(
                text("No response.")
                    .size(TEXT_SM)
                    .color(t.on_raised.text_muted),
            );
        }
    }

    column![
        header,
        scroll::vertical(t, content).height(Length::Fill),
    ]
    .spacing(SPACE_MD)
    .height(Length::Fill)
    .into()
}

fn section_label<'a>(t: &'a Tokens, label: &'static str) -> Element<'a, Message> {
    text(label)
        .size(TEXT_CAPTION)
        .font(ui_font_medium())
        .color(t.on_raised.text_muted)
        .into()
}

fn mono_line<'a>(t: &'a Tokens, value: String) -> Element<'a, Message> {
    text(value)
        .size(TEXT_SM)
        .font(mono())
        .line_height(line(LINE_MD))
        .color(t.text)
        .into()
}

fn mono_block<'a>(t: &'a Tokens, value: String) -> Element<'a, Message> {
    container(
        text(value)
            .size(TEXT_CAPTION + 1.0)
            .font(mono())
            .line_height(line(LINE_SM))
            .color(t.text),
    )
    .width(Length::Fill)
    .padding(SPACE_MD)
    .style(move |_| container::Style {
        background: Some(Background::Color(t.surface)),
        border: Border {
            color: t.on_raised.border,
            width: HAIRLINE,
            radius: RADIUS_XS.into(),
        },
        ..Default::default()
    })
    .into()
}

fn request_body_text(request: &rustman_core::domain::model::Request) -> Option<String> {
    use rustman_core::domain::model::BodyKind;
    match request.body.kind {
        BodyKind::None => None,
        BodyKind::Json | BodyKind::Xml | BodyKind::Text => {
            (!request.body.text.is_empty()).then(|| request.body.text.clone())
        }
        BodyKind::GraphQl => {
            if request.body.graphql_variables.trim().is_empty() {
                (!request.body.text.is_empty()).then(|| request.body.text.clone())
            } else {
                Some(format!(
                    "{}\n\n{}",
                    request.body.text, request.body.graphql_variables
                ))
            }
        }
        BodyKind::Form | BodyKind::FormUrlEncoded => {
            let lines: Vec<String> = request
                .body
                .form
                .iter()
                .filter(|field| field.enabled)
                .map(|field| format!("{}={}", field.key, field.value))
                .collect();
            (!lines.is_empty()).then(|| lines.join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::collection::{Collection, SavedRequest};
    use crate::state::runner::RunnerFinished;

    fn state_with_collection() -> (crate::test_support::TempDir, AppState) {
        let dir = crate::test_support::TempDir::new("runner-dialog");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let collection = Collection::new("Shop".into());
        let id = collection.id.clone();
        state.collections.push(collection);
        let mut request = SavedRequest::new_in(id.clone(), "List orders".into());
        request.url = "https://api.example.com/orders".into();
        state.requests.entry(id).or_default().push(request);
        state.runner.open = true;
        state.runner.collection_id = state.collections.first().map(|c| c.id.clone());
        let selected = state
            .requests
            .values()
            .flatten()
            .map(|request| request.id.clone())
            .collect();
        state.runner.selected = selected;
        (dir, state)
    }

    #[test]
    fn the_runner_dialog_renders_idle_running_paused_finished_and_error_states() {
        let (_dir, mut state) = state_with_collection();
        state.runner.data_error = Some("broken.csv: unterminated quote".into());
        state.runner.error = Some("Select at least one request to run.".into());
        let _ = runner_dialog(&state);

        let outcome = rustman_core::runner::RequestOutcome {
            iteration: 1,
            iteration_data: Default::default(),
            request_id: "r".into(),
            name: "List orders".into(),
            method: rustman_core::domain::request::HttpMethod::Get,
            url: "https://api.example.com/orders".into(),
            status: 200,
            duration_ms: 12,
            size: 34,
            error: None,
            tests: vec![rustman_core::runner::TestOutcome {
                name: "ok".into(),
                passed: true,
            }],
            passed: true,
            skipped: false,
            skip_reason: None,
            request: rustman_core::domain::model::Request::from(
                SavedRequest::new_in(state.collections[0].id.clone(), "List orders".into()),
            ),
            response: Some(crate::domain::response::HttpResponse {
                status: 200,
                status_text: "OK".into(),
                body: "{}".into(),
                body_size: 2,
                ..Default::default()
            }),
        };
        state.runner.outcomes = vec![outcome.clone()];
        state.runner.selected_outcome = Some(0);
        state.runner.planned_total = 2;
        state.runner.phase = RunnerPhase::Running;
        let _ = runner_dialog(&state);

        state.runner.phase = RunnerPhase::Paused;
        let _ = runner_dialog(&state);

        state.runner.phase = RunnerPhase::Done;
        state.runner.report = Some(rustman_core::runner::RunReport {
            iterations: vec![rustman_core::runner::IterationReport {
                iteration: 1,
                data: Default::default(),
                outcomes: vec![outcome],
            }],
            cancelled: false,
            env_changed: false,
            collection_vars_changed: Default::default(),
            secret_values: Vec::new(),
        });
        let _ = runner_dialog(&state);
        let _ = RunnerFinished {
            report: state.runner.report.clone().unwrap(),
            env: None,
            env_id: None,
        };
    }
}
