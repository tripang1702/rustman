//! The read-only response example page shown in the main area: the request
//! snapshot the example was saved with, the response it shows, and a "Try"
//! button that sends the snapshot in a new unlinked tab.

use iced::widget::{Space, column, container, row};
use iced::{Alignment, Background, Border, Element, Length, Padding};

use crate::app::AppState;
use crate::domain::collection::{ExampleResponse, SavedRequestSnapshot};
use crate::domain::request::{AuthType, BodyType, FormFieldType};
use crate::message::{ExampleMsg, Message};
use crate::ui::components::button::{Size, Variant, button_with_icon};
use crate::ui::components::icon_button::{IconSize, icon_button};
use crate::ui::components::{scroll, tooltip};
use crate::ui::icons;
use crate::ui::theme::{
    HAIRLINE, ICON_MD, LINE_LG, LINE_MD, LINE_SM, mono, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_XL,
    SPACE_XS, TAB_STRIP_HEIGHT, TEXT_CAPTION, TEXT_LG, TEXT_MD, TEXT_SM, Tokens, ui_font_medium,
    line,
};
use crate::ui::widgets::font::text;

const CONTENT_WIDTH: f32 = 900.0;
/// Longest body preview rendered inline; examples can hold large bodies.
const BODY_PREVIEW_LIMIT: usize = 64 * 1024;

pub fn view<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let Some(view) = state.example_view.as_ref() else {
        return Space::new().into();
    };
    let Some(request) = state
        .requests
        .get(&view.collection_id)
        .and_then(|requests| requests.iter().find(|r| r.id == view.request_id))
    else {
        return Space::new().into();
    };
    let Some(example) = request.examples.iter().find(|e| e.id == view.example_id) else {
        return Space::new().into();
    };
    let content = column![
        section(
            t,
            "Request",
            request_details(&example.request, &request.description, t),
        ),
        section(t, "Response", response_details(&example.response, t)),
    ]
    .spacing(SPACE_LG)
    .width(Length::Fill)
    .max_width(CONTENT_WIDTH)
    .padding(SPACE_XL);
    column![
        header(&request.name, &example.name, &example.response, t),
        scroll::vertical(t, content).height(Length::Fill),
    ]
    .spacing(0.0)
    .height(Length::Fill)
    .into()
}

fn header<'a>(
    request_name: &'a str,
    example_name: &'a str,
    response: &'a ExampleResponse,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let status = if response.status_text.trim().is_empty() {
        response.status.to_string()
    } else {
        format!("{} {}", response.status, response.status_text)
    };
    let try_button = button_with_icon(t, icons::play(), "Try", Variant::Primary, Size::Compact)
        .on_press(Message::Example(ExampleMsg::Try));
    let try_button = tooltip(
        t,
        try_button,
        "Open a copy of this request in a new tab and send it",
        None,
    );
    let close = icon_button(t, icons::close(), IconSize::Medium)
        .on_press(Message::Example(ExampleMsg::Closed));
    let close = tooltip(t, close, "Close example", None);
    container(
        row![
            icons::file_plus().size(ICON_MD).color(t.text_muted),
            text(example_name)
                .size(TEXT_LG)
                .line_height(line(LINE_LG))
                .font(ui_font_medium())
                .color(t.text),
            text(format!("on {request_name}"))
                .size(TEXT_CAPTION)
                .color(t.text_subtle),
            Space::new().width(Length::Fill),
            text(status)
                .size(TEXT_SM)
                .font(mono())
                .color(t.status_color(response.status)),
            try_button,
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

fn section<'a>(
    t: &'a Tokens,
    title: &'static str,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    container(
        column![
            text(title)
                .size(TEXT_MD)
                .font(ui_font_medium())
                .color(t.text),
            Space::new().height(SPACE_XS),
            content,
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

fn request_details<'a>(
    snapshot: &'a SavedRequestSnapshot,
    description: &'a str,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let mut content = column![].spacing(SPACE_MD);
    content = content.push(
        row![
            text(snapshot.method.as_str())
                .size(TEXT_SM)
                .font(mono())
                .color(t.method_color(snapshot.method.as_str())),
            text(snapshot.url.as_str())
                .size(TEXT_SM)
                .font(mono())
                .color(t.text)
                .width(Length::Fill)
                .wrapping(iced_core::text::Wrapping::WordOrGlyph),
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Start),
    );
    if !description.trim().is_empty() {
        content = content.push(body_text(description, t));
    }
    let auth = auth_label(snapshot);
    if !auth.is_empty() {
        content = content.push(meta_line(t, "Auth", auth));
    }
    if let Some(headers) = pairs(t, "Headers", enabled_pairs(&snapshot.headers)) {
        content = content.push(headers);
    }
    if let Some(params) = pairs(t, "Query params", enabled_pairs(&snapshot.params)) {
        content = content.push(params);
    }
    match snapshot.body_type {
        BodyType::None => {}
        BodyType::Json | BodyType::Xml | BodyType::Text => {
            if !snapshot.body.is_empty() {
                let label = match snapshot.body_type {
                    BodyType::Json => "Body (JSON)",
                    BodyType::Xml => "Body (XML)",
                    _ => "Body",
                };
                content = content.push(body_block(t, label, &snapshot.body));
            }
        }
        BodyType::GraphQL => {
            if !snapshot.body.is_empty() {
                content = content.push(body_block(t, "GraphQL query", &snapshot.body));
            }
            if !snapshot.graphql_variables.trim().is_empty() {
                content = content.push(body_block(
                    t,
                    "GraphQL variables",
                    &snapshot.graphql_variables,
                ));
            }
        }
        BodyType::FormData | BodyType::FormUrlEncoded => {
            let multipart = snapshot.body_type == BodyType::FormData;
            let rows: Vec<(String, String)> = snapshot
                .form_data_fields
                .iter()
                .filter(|field| field.enabled && !field.key.trim().is_empty())
                .map(|field| {
                    let value = if multipart && field.field_type == FormFieldType::File {
                        field
                            .file_name
                            .clone()
                            .unwrap_or_else(|| "[file]".to_owned())
                    } else {
                        field.value.clone()
                    };
                    (field.key.clone(), value)
                })
                .collect();
            let label = if multipart {
                "Form body"
            } else {
                "Form URL encoded body"
            };
            if let Some(form) = pairs(t, label, rows) {
                content = content.push(form);
            }
        }
    }
    if !snapshot.tags.is_empty() {
        content = content.push(meta_line(t, "Tags", snapshot.tags.join(", ")));
    }
    content.into()
}

fn response_details<'a>(response: &'a ExampleResponse, t: &'a Tokens) -> Element<'a, Message> {
    let mut content = column![].spacing(SPACE_MD);
    let status = if response.status_text.trim().is_empty() {
        response.status.to_string()
    } else {
        format!("{} {}", response.status, response.status_text)
    };
    content = content.push(
        row![
            text(status)
                .size(TEXT_SM)
                .font(mono())
                .color(t.status_color(response.status)),
            text(rustman_core::text::human_size(response.size))
                .size(TEXT_SM)
                .color(t.text_muted),
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center),
    );
    let headers: Vec<(String, String)> = response
        .headers
        .iter()
        .filter(|(name, _)| !name.trim().is_empty())
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    if let Some(headers) = pairs(t, "Response headers", headers) {
        content = content.push(headers);
    }
    if response.body_is_binary {
        content = content.push(meta_line(
            t,
            "Body",
            format!(
                "Binary response ({} bytes)",
                response.size
            ),
        ));
    } else if response.body.is_empty() {
        content = content.push(meta_line(t, "Body", "Empty body".to_owned()));
    } else {
        content = content.push(body_block(t, "Response body", &response.body));
    }
    content.into()
}

fn auth_label(snapshot: &SavedRequestSnapshot) -> &'static str {
    match snapshot.auth_type {
        AuthType::None => "",
        AuthType::Inherit => "Inherited from collection or folder",
        AuthType::Basic => "Basic",
        AuthType::Bearer => "Bearer token",
        AuthType::ApiKey => "API key",
        AuthType::JwtUser => "JWT",
        AuthType::Cookie => "Cookie",
        AuthType::Wsse => "WSSE UsernameToken",
        AuthType::OAuth2 => "OAuth 2.0",
        AuthType::AwsV4 => "AWS Signature Version 4",
        AuthType::Digest => "Digest",
        AuthType::Ntlm => "NTLM",
    }
}

fn enabled_pairs(rows: &[crate::domain::request::KeyValue]) -> Vec<(String, String)> {
    rows.iter()
        .filter(|row| row.enabled && !row.key.trim().is_empty())
        .map(|row| (row.key.clone(), row.value.clone()))
        .collect()
}

fn meta_line<'a>(
    t: &'a Tokens,
    label: &'static str,
    value: impl Into<String>,
) -> Element<'a, Message> {
    let value: String = value.into();
    row![
        text(label)
            .size(TEXT_CAPTION)
            .font(ui_font_medium())
            .color(t.text_muted)
            .width(120.0),
        text(value)
            .size(TEXT_SM)
            .line_height(line(LINE_SM))
            .color(t.text)
            .width(Length::Fill)
            .wrapping(iced_core::text::Wrapping::WordOrGlyph),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Start)
    .into()
}

fn pairs<'a>(
    t: &'a Tokens,
    label: &'static str,
    rows: Vec<(String, String)>,
) -> Option<Element<'a, Message>> {
    if rows.is_empty() {
        return None;
    }
    let mut list = column![].spacing(SPACE_XS);
    for (key, value) in rows {
        list = list.push(
            row![
                text(key)
                    .size(TEXT_SM)
                    .font(mono())
                    .color(t.accent_text)
                    .width(220.0),
                text(value)
                    .size(TEXT_SM)
                    .line_height(line(LINE_SM))
                    .font(mono())
                    .color(t.text)
                    .width(Length::Fill)
                    .wrapping(iced_core::text::Wrapping::WordOrGlyph),
            ]
            .spacing(SPACE_MD)
            .align_y(Alignment::Start),
        );
    }
    Some(
        column![
            text(label)
                .size(TEXT_CAPTION)
                .font(ui_font_medium())
                .color(t.text_muted),
            Space::new().height(SPACE_XS),
            list,
        ]
        .spacing(0.0)
        .into(),
    )
}

fn body_text<'a>(value: &'a str, t: &'a Tokens) -> Element<'a, Message> {
    text(value)
        .size(TEXT_MD)
        .line_height(line(LINE_MD))
        .color(t.text)
        .width(Length::Fill)
        .wrapping(iced_core::text::Wrapping::WordOrGlyph)
        .into()
}

fn body_block<'a>(t: &'a Tokens, label: &'static str, body: &'a str) -> Element<'a, Message> {
    let head = rustman_core::text::head_capped(body, BODY_PREVIEW_LIMIT);
    let truncated = head.len() < body.len();
    let block = container(
        text(head)
            .size(TEXT_SM)
            .font(mono())
            .color(t.text)
            .width(Length::Fill)
            .wrapping(iced_core::text::Wrapping::WordOrGlyph),
    )
    .width(Length::Fill)
    .padding(SPACE_MD)
    .style(move |_| container::Style {
        background: Some(Background::Color(t.canvas)),
        border: Border {
            color: t.border,
            width: HAIRLINE,
            radius: RADIUS_SM.into(),
        },
        ..Default::default()
    });
    let mut section = column![
        text(label)
            .size(TEXT_CAPTION)
            .font(ui_font_medium())
            .color(t.text_muted),
        Space::new().height(SPACE_XS),
        block,
    ]
    .spacing(0.0);
    if truncated {
        section = section.push(
            container(
                text(format!(
                    "Showing the first {} of {}",
                    rustman_core::text::human_size(head.len()),
                    rustman_core::text::human_size(body.len())
                ))
                .size(TEXT_CAPTION)
                .color(t.text_muted),
            )
            .padding(Padding {
                top: SPACE_XS,
                ..Padding::ZERO
            }),
        );
    }
    section.into()
}

#[cfg(test)]
mod tests {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::{Id, Operation};
    use iced::{Pixels, Rectangle};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use super::*;
    use crate::domain::collection::{Collection, ResponseExample};
    use crate::domain::request::HttpMethod;
    use crate::state::examples::ExampleView;
    use crate::test_support::{TempDir, kv};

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

    fn rendered_texts(state: &AppState) -> Vec<String> {
        let mut renderer = iced::futures::executor::block_on(
            <iced::Renderer as Headless>::new(crate::ui::theme::ui_font(), Pixels(16.0), Some("tiny-skia")),
        )
        .expect("software renderer");
        let mut ui = UserInterface::build(
            view(state, state.tokens()),
            iced::Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let mut texts = Texts::default();
        ui.operate(&renderer, &mut texts);
        texts.0
    }

    #[test]
    fn the_example_page_shows_the_snapshot_request_and_response() {
        let dir = TempDir::new("example-page");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let collection = Collection {
            description: String::new(),
            id: "api".into(),
            name: "API".into(),
            created_at: 0,
            source: None,
            variables: Vec::new(),
            settings: None,
            tags: Vec::new(),
        };
        state.collections.push(collection);
        let mut request = crate::domain::collection::SavedRequest::new_in("api".into(), "List pets".into());
        request.id = "req".into();
        request.description = "Lists every pet".into();
        request.method = HttpMethod::Get;
        request.url = "https://api.example.com/pets?limit=10".into();
        request.headers = vec![kv("h1", "X-Trace", "abc", true)];
        request.auth_type = crate::domain::request::AuthType::Bearer;
        request.body_type = crate::domain::request::BodyType::Json;
        request.body = "{\"filter\":\"all\"}".into();
        let example = ResponseExample::new(
            "Happy path".into(),
            SavedRequestSnapshot::from(&request),
            ExampleResponse {
                status: 201,
                status_text: "Created".into(),
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: "{\"created\":true}".into(),
                body_is_binary: false,
                size: 16,
            },
        );
        let example_id = example.id.clone();
        request.examples.push(example);
        state.requests.insert("api".into(), vec![request]);
        state.example_view = Some(ExampleView {
            collection_id: "api".into(),
            request_id: "req".into(),
            example_id: example_id.clone(),
        });

        let texts = rendered_texts(&state);
        let joined = texts.join("\n");
        for expected in [
            "Happy path",
            "on List pets",
            "201 Created",
            "Request",
            "GET",
            "https://api.example.com/pets?limit=10",
            "Lists every pet",
            "Bearer token",
            "X-Trace",
            "abc",
            "Body (JSON)",
            "{\"filter\":\"all\"}",
            "Response",
            "Response headers",
            "Content-Type",
            "application/json",
            "Response body",
            "{\"created\":true}",
            "Try",
        ] {
            assert!(texts.iter().any(|t| t == expected), "missing {expected:?} in {joined:?}");
        }

        {
            let example = &mut state.requests.get_mut("api").unwrap()[0].examples[0];
            example.response.body.clear();
            example.response.body_is_binary = true;
            example.response.size = 1234;
        }
        let texts = rendered_texts(&state).join("\n");
        assert!(texts.contains("Binary response (1234 bytes)"));

        {
            let example = &mut state.requests.get_mut("api").unwrap()[0].examples[0];
            example.response.body_is_binary = false;
            example.response.size = 0;
        }
        assert!(rendered_texts(&state).iter().any(|t| t == "Empty body"));
    }
}
