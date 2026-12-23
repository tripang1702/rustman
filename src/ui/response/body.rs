use std::fmt::Write as _;

use iced::{
    Alignment, Background, Border, ContentFit, Element, Length,
    widget::{Space, button, column, container, image as image_widget, rich_text, row, span as rich_span},
};

use crate::{
    domain::response::{BinaryPreviewKind, HttpResponse},
    message::{HtmlViewMode, Message, ResponseMsg},
    services::format::{HtmlAlign, HtmlBlock, HtmlDocument, HtmlListMarker, HtmlSpan},
    services::spreadsheet::ParsedSheet,
    state::tabs::{RequestTabState, ResponsePreview},
    ui::{
        icons,
        theme::{
            mono, Palette, SPACE_LG, SPACE_XS, TEXT_CAPTION, TEXT_LG, TEXT_MD, TEXT_SM, ui_font,
            ui_font_medium,
        },
    },
};
use crate::ui::widgets::font::{text, text_input};

pub fn view(tab: &RequestTabState) -> Element<'_, Message> {
    let Some(resp) = tab.response.as_ref() else {
        return Space::new().into();
    };

    if resp.is_binary {
        // An oversized binary download has no bytes kept in memory at all, so
        // there is nothing to build a preview from. Say that plainly rather
        // than falling through to a preview that can never appear.
        if resp.body_stored && resp.binary_data.is_none() {
            return binary_view_with_note(
                resp,
                "This download is too large to preview in the app. \
                 The response completed successfully — only the in-app preview is skipped.",
            );
        }
        return match &tab.response_preview {
            ResponsePreview::Spreadsheet(Ok(sheet)) => spreadsheet_view(sheet),
            ResponsePreview::Spreadsheet(Err(err)) => binary_view_with_note(resp, err),
            ResponsePreview::Image(Ok(image)) => image_view(resp, image),
            ResponsePreview::Image(Err(err)) => binary_view_with_note(resp, err),
            ResponsePreview::None => {
                if tab.viewer_processing
                    && matches!(resp.binary_preview_kind(), BinaryPreviewKind::Image)
                {
                    binary_view_with_note(resp, "Rendering image preview…")
                } else {
                    binary_view(resp)
                }
            }
        };
    }

    if resp.is_html() {
        return html_body(tab, resp);
    }

    text_body(tab, resp)
}

/// An HTML response body: a preview/raw mode toggle above either the
/// natively rendered preview or the raw source in the response viewer.
fn html_body<'a>(tab: &'a RequestTabState, resp: &'a HttpResponse) -> Element<'a, Message> {
    let toolbar = html_toolbar(tab.html_view, !resp.body_stored);
    let content: Element<'a, Message> = match tab.html_view {
        HtmlViewMode::Preview => {
            if tab.viewer_processing {
                container(text("Parsing…").size(TEXT_SM).color(Palette::text_subtle()))
                    .padding([8, 12])
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
            } else if let Some(doc) = tab.html_preview.as_ref() {
                html_preview_view(doc, tab)
            } else {
                Space::new().into()
            }
        }
        HtmlViewMode::Raw => text_body(tab, resp),
    };
    column![toolbar, content].height(Length::Fill).into()
}

fn html_toolbar<'a>(mode: HtmlViewMode, full_body: bool) -> Element<'a, Message> {
    let (open_action, save_action): (Element<'a, Message>, Element<'a, Message>) = if full_body {
        (open_in_browser_button(), save_text_button())
    } else {
        (Space::new().width(0).into(), Space::new().width(0).into())
    };
    container(
        row![
            html_view_toggle(mode),
            Space::new().width(Length::Fill),
            open_action,
            save_action,
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([8, 12])
    .width(Length::Fill)
    .into()
}

fn html_view_toggle(current: HtmlViewMode) -> Element<'static, Message> {
    let option = |label: &'static str, mode: HtmlViewMode| {
        let active = current == mode;
        button(
            text(label)
                .size(TEXT_SM)
                .font(if active { ui_font_medium() } else { ui_font() }),
        )
        .on_press(Message::Response(ResponseMsg::HtmlViewModeSelected(mode)))
        .padding([4, 10])
        .style(move |_t, status| {
            let hovered = matches!(status, iced::widget::button::Status::Hovered);
            iced::widget::button::Style {
                background: if active {
                    Some(Background::Color(Palette::accent_soft()))
                } else if hovered {
                    Some(Background::Color(Palette::hover()))
                } else {
                    None
                },
                text_color: if active {
                    Palette::accent()
                } else {
                    Palette::text_muted()
                },
                border: Border {
                    radius: 6.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
    };
    container(row![
        option("Preview", HtmlViewMode::Preview),
        option("Raw", HtmlViewMode::Raw),
    ])
    .padding(2)
    .style(|_t| iced::widget::container::Style {
        background: Some(Background::Color(Palette::surface_high())),
        border: Border {
            color: Palette::border_subtle(),
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    })
    .into()
}

fn html_preview_view<'a>(doc: &'a HtmlDocument, tab: &'a RequestTabState) -> Element<'a, Message> {
    let base_url = tab
        .sent
        .as_ref()
        .and_then(|sent| sent.request_line.split_whitespace().nth(1));
    let mut blocks = column![].width(Length::Fill);
    for block in &doc.blocks {
        blocks = blocks.push(html_block_view(block, base_url));
    }
    let t = Palette::tokens();
    container(
        crate::ui::components::scroll::vertical(
            t,
            container(blocks).padding([10, 14]).width(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn html_block_view<'a>(block: &'a HtmlBlock, base_url: Option<&'a str>) -> Element<'a, Message> {
    match block {
        HtmlBlock::Heading { level, align, spans } => {
            let size = match level {
                1 => 24.0,
                2 => 20.0,
                3 => 17.0,
                4 => TEXT_LG,
                _ => TEXT_MD,
            };
            container(html_rich_text(spans, base_url, size, true, *align))
                .padding([8, 0])
                .width(Length::Fill)
                .into()
        }
        HtmlBlock::Paragraph { align, spans } => {
            container(html_rich_text(spans, base_url, TEXT_MD, false, *align))
                .padding([2, 0])
                .width(Length::Fill)
                .into()
        }
        HtmlBlock::ListItem {
            marker,
            depth,
            align,
            spans,
        } => {
            let (marker, marker_width) = match marker {
                HtmlListMarker::Bullet => ("•".to_owned(), 12.0),
                HtmlListMarker::Ordered(number) => (format!("{number}."), 24.0),
            };
            let line = row![
                Space::new().width(4.0 + *depth as f32 * 16.0),
                container(text(marker).size(TEXT_MD).color(Palette::text_muted()))
                    .width(Length::Fixed(marker_width)),
                html_rich_text(spans, base_url, TEXT_MD, false, *align),
            ]
            .spacing(2);
            container(line)
                .padding([2, 0])
                .width(Length::Fill)
                .into()
        }
        HtmlBlock::Quote { align, spans } => container(html_rich_text_colored(
            spans,
            base_url,
            TEXT_MD,
            false,
            *align,
            Palette::text_muted(),
        ))
        .padding([6, 10])
        .width(Length::Fill)
        .style(|_t| iced::widget::container::Style {
            background: Some(Background::Color(Palette::surface_high())),
            border: Border {
                color: Palette::border_subtle(),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        })
        .into(),
        HtmlBlock::Code { text: code } => {
            let t = Palette::tokens();
            let code = text(code.as_str())
                .font(mono())
                .size(TEXT_SM)
                .color(Palette::text());
            container(
                crate::ui::components::scroll::both(
                    t,
                    container(code).padding([8, 10]),
                )
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding([2, 0])
            .style(|_t| iced::widget::container::Style {
                background: Some(Background::Color(Palette::surface_high())),
                border: Border {
                    color: Palette::border_subtle(),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            })
            .into()
        }
        HtmlBlock::TableRow { header, cells } => {
            let mut line = iced::widget::Row::new().spacing(8).width(Length::Fill);
            for cell in cells {
                line = line.push(
                    container(html_rich_text(
                        cell,
                        base_url,
                        TEXT_SM,
                        *header,
                        HtmlAlign::Left,
                    ))
                    .width(Length::Fill),
                );
            }
            let row = container(line).padding([6, 8]).width(Length::Fill);
            if *header {
                row.style(|_t| iced::widget::container::Style {
                    background: Some(Background::Color(Palette::surface_high())),
                    border: Border {
                        radius: 4.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .into()
            } else {
                row.into()
            }
        }
        HtmlBlock::Rule => container(
            container(Space::new().width(Length::Fill).height(1))
                .width(Length::Fill)
                .style(|_t| iced::widget::container::Style {
                    background: Some(Background::Color(Palette::border_subtle())),
                    ..Default::default()
                }),
        )
        .padding([8, 0])
        .width(Length::Fill)
        .into(),
        HtmlBlock::Note(note) => {
            container(text(note).size(TEXT_CAPTION).color(Palette::text_subtle()))
                .padding([6, 0])
                .width(Length::Fill)
                .into()
        }
    }
}

fn html_rich_text<'a>(
    spans: &'a [HtmlSpan],
    base_url: Option<&'a str>,
    size: f32,
    base_bold: bool,
    align: HtmlAlign,
) -> Element<'a, Message> {
    html_rich_text_colored(spans, base_url, size, base_bold, align, Palette::text())
}

fn html_rich_text_colored<'a>(
    spans: &'a [HtmlSpan],
    base_url: Option<&'a str>,
    size: f32,
    base_bold: bool,
    align: HtmlAlign,
    color: iced::Color,
) -> Element<'a, Message> {
    let spans: Vec<iced::widget::text::Span<'a, String, iced::Font>> = spans
        .iter()
        .map(|span| {
            let mut font = if span.code { mono() } else { ui_font() };
            if span.bold || base_bold {
                font.weight = iced::font::Weight::Bold;
            }
            if span.italic {
                font.style = iced::font::Style::Italic;
            }
            let mut out = rich_span::<String, iced::Font>(span.text.as_str())
                .font(font)
                .size(size);
            if span.underline {
                out = out.underline(true);
            }
            if span.strikethrough {
                out = out.strikethrough(true);
            }
            if let Some(href) = span.link.as_deref()
                && let Some(url) = resolve_preview_link(href, base_url)
            {
                out = out.link(url).color(Palette::accent()).underline(true);
            }
            out
        })
        .collect();
    rich_text(spans)
        .size(size)
        .line_height(crate::ui::theme::line(size + 6.0))
        .width(Length::Fill)
        .align_x(html_alignment(align))
        .color(color)
        .on_link_click(|url| Message::App(crate::message::AppMsg::OpenUrl(url)))
        .into()
}

fn html_alignment(align: HtmlAlign) -> iced::alignment::Horizontal {
    match align {
        HtmlAlign::Left => iced::alignment::Horizontal::Left,
        HtmlAlign::Center => iced::alignment::Horizontal::Center,
        HtmlAlign::Right => iced::alignment::Horizontal::Right,
    }
}

fn resolve_preview_link(href: &str, base: Option<&str>) -> Option<String> {
    let href = href.trim();
    if href.is_empty() || href.starts_with('#') {
        return None;
    }
    let lower = href.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(href.to_owned());
    }
    if lower.starts_with("javascript:") || lower.starts_with("data:") {
        return None;
    }
    if href.starts_with("//") {
        return Some(format!("https:{href}"));
    }
    if lower.starts_with("mailto:") {
        return Some(href.to_owned());
    }
    let base = base?;
    let (scheme, rest) = base.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority_end = rest
        .find(|c: char| matches!(c, '/' | '?' | '#'))
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let base_path = &rest[authority_end..];
    if href.starts_with('/') {
        return Some(format!("{scheme}://{authority}{href}"));
    }
    if let Some(query) = href.strip_prefix('?') {
        let path = base_path
            .split(|c: char| matches!(c, '#' | '?'))
            .next()
            .unwrap_or("");
        return Some(format!("{scheme}://{authority}{path}?{query}"));
    }
    let base_path = base_path
        .split(|c: char| matches!(c, '#' | '?'))
        .next()
        .unwrap_or(base_path);
    let dir_end = base_path.rfind('/').map_or(0, |index| index + 1);
    Some(format!(
        "{scheme}://{authority}{}{href}",
        &base_path[..dir_end]
    ))
}

fn text_body<'a>(tab: &'a RequestTabState, resp: &'a HttpResponse) -> Element<'a, Message> {
    let body: Element<Message> = if tab.viewer_processing {
        container(text("Parsing…").size(TEXT_SM).color(Palette::text_subtle()))
            .padding([8, 12])
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        tab.response_editor
            .view()
            .map(|m| Message::Response(ResponseMsg::ViewerEdited(m)))
    };
    let mut panel = column![].height(Length::Fill);
    if let Some(bar) = paging_bar(tab, resp) {
        panel = panel.push(bar);
    }
    if tab.viewer_search.open {
        panel = panel.push(find_bar(&tab.viewer_search));
    }
    panel
        .push(container(body).width(Length::Fill).height(Length::Fill))
        .into()
}

/// Shown only for a body too large for one viewer page: which page this
/// is, how much of the body it holds, and the page arrows.
fn paging_bar<'a>(tab: &RequestTabState, resp: &HttpResponse) -> Option<Element<'a, Message>> {
    let held = tab.response_truncated_bytes?;
    let page_count = tab.viewer_page_count();
    let (start, end) = tab.viewer_page_span();
    let mut note = format!(
        "Page {} of {} · showing {} of {}",
        tab.viewer_page + 1,
        page_count,
        human_bytes(end - start),
        human_bytes(held),
    );
    let beyond = resp.body_size.saturating_sub(resp.body.len());
    if resp.body_stored && beyond > 0 {
        let _ = write!(note, " (+{} past the preview limit)", human_bytes(beyond));
    }
    let page = tab.viewer_page;
    let step = |icon: iced::widget::Text<'a>, enabled: bool, msg: ResponseMsg| {
        button(icon.size(11).color(Palette::text_muted()))
            .padding([4, 6])
            .style(crate::ui::styles::ghost_button)
            .on_press_maybe(enabled.then_some(Message::Response(msg)))
    };
    Some(
        container(
            row![
                text(note).size(TEXT_CAPTION).color(Palette::warning()),
                Space::new().width(Length::Fill),
                step(icons::arrow_left(), page > 0, ResponseMsg::ViewerPagePrev),
                step(icons::arrow_right(), page + 1 < page_count, ResponseMsg::ViewerPageNext),
            ]
            .spacing(2)
            .align_y(Alignment::Center),
        )
        .padding([2, 12])
        .width(Length::Fill)
        .into(),
    )
}

/// Widget id of the find field, for focus operations.
pub const SEARCH_INPUT_ID: &str = "response-body-search";

/// The body find bar: query field, match-case toggle, "3 / 41" counter,
/// previous/next and close. It searches the whole body, across pages (see
/// `services::format::BodySearch`); everything shown here was computed when
/// the query changed, so rendering does no searching. The query itself is
/// clamped to `MAX_SEARCH_QUERY_BYTES`, so the field never shapes a
/// megabyte paste.
fn find_bar(search: &crate::services::format::BodySearch) -> Element<'_, Message> {
    let has_matches = !search.matches.is_empty();

    let input = text_input("Find in body", &search.query)
        .id(SEARCH_INPUT_ID)
        .on_input(|q| Message::Response(ResponseMsg::SearchQueryChanged(q)))
        // Fallback only: `FindKeys` handles Enter itself so it can tell
        // Shift+Enter apart.
        .on_submit(Message::Response(ResponseMsg::SearchNext))
        .size(TEXT_SM)
        .padding([3, 8])
        .width(Length::Fixed(240.0))
        .style(crate::ui::styles::field_input);

    let counter: Element<Message> = match search.counter() {
        Some(label) => text(label)
            .size(TEXT_CAPTION)
            .color(if search.no_results() {
                Palette::error()
            } else {
                Palette::text_muted()
            })
            .into(),
        None => Space::new().into(),
    };

    let case_on = search.case_sensitive;
    let case_toggle = crate::ui::styles::tip(
        button(text("Aa").size(TEXT_SM).font(mono()))
            .on_press(Message::Response(ResponseMsg::SearchToggleCase))
            .padding([2, 6])
            .style(move |theme, status| {
                let mut style = crate::ui::styles::ghost_button(theme, status);
                if case_on {
                    style.background = Some(Background::Color(Palette::accent_soft()));
                    style.text_color = Palette::accent();
                }
                style
            }),
        if case_on {
            "Match case: on"
        } else {
            "Match case: off"
        },
    );

    let step_button = |icon: iced::widget::Text<'static>, msg: ResponseMsg, label: &str| {
        let btn = button(icon.size(11))
            .padding([4, 6])
            .style(crate::ui::styles::ghost_button);
        let btn = if has_matches {
            btn.on_press(Message::Response(msg))
        } else {
            btn
        };
        crate::ui::styles::tip(btn, label.to_owned())
    };

    let bar = row![
        icons::search().size(11).color(Palette::text_subtle()),
        Element::new(FindKeys {
            input: input.into()
        }),
        case_toggle,
        // Fixed width so the step buttons don't shift as the count changes
        // under the pointer.
        container(counter).width(Length::Fixed(96.0)),
        step_button(
            icons::arrow_up(),
            ResponseMsg::SearchPrev,
            "Previous match (Shift+Enter)"
        ),
        step_button(
            icons::arrow_down(),
            ResponseMsg::SearchNext,
            "Next match (Enter)"
        ),
        crate::ui::styles::tip(
            button(icons::close().size(11))
                .on_press(Message::Response(ResponseMsg::SearchClose))
                .padding([4, 6])
                .style(crate::ui::styles::ghost_button),
            "Close (Esc)",
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    container(bar)
        .padding([4, 12])
        .width(Length::Fill)
        .into()
}

/// Keys the find field owns while it is focused: Enter / F3 step forward and
/// Shift+Enter / Shift+F3 back (a bare `text_input` can't tell those apart —
/// `on_submit` carries no modifiers), Escape closes the bar, and Ctrl+F
/// re-selects the query. The keys are captured so nothing else acts on them;
/// while the field is not focused every event passes straight through.
struct FindKeys<'a> {
    input: Element<'a, Message>,
}

impl FindKeys<'_> {
    /// Whether the wrapped `text_input` has keyboard focus. Its state is
    /// checked by tag before the downcast, so a different child widget can
    /// never trigger the downcast's panic (fatal under `panic = "abort"`).
    fn input_focused(tree: &iced::advanced::widget::Tree) -> bool {
        use iced::advanced::widget::tree;
        type InputState =
            iced::widget::text_input::State<<iced::Renderer as iced::advanced::text::Renderer>::Paragraph>;
        tree.tag == tree::Tag::of::<InputState>()
            && tree.state.downcast_ref::<InputState>().is_focused()
    }
}

impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> for FindKeys<'_> {
    fn size(&self) -> iced::Size<Length> {
        self.input.as_widget().size()
    }

    fn size_hint(&self) -> iced::Size<Length> {
        self.input.as_widget().size_hint()
    }

    fn children(&self) -> Vec<iced::advanced::widget::Tree> {
        vec![iced::advanced::widget::Tree::new(&self.input)]
    }

    fn diff(&self, tree: &mut iced::advanced::widget::Tree) {
        tree.diff_children(std::slice::from_ref(&self.input));
    }

    fn layout(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        renderer: &iced::Renderer,
        limits: &iced::advanced::layout::Limits,
    ) -> iced::advanced::layout::Node {
        self.input
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        self.input
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        event: &iced::Event,
        layout: iced::advanced::Layout<'_>,
        cursor: iced::advanced::mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn iced::advanced::Clipboard,
        shell: &mut iced::advanced::Shell<'_, Message>,
        viewport: &iced::Rectangle,
    ) {
        use iced::keyboard::{self, Key, key::Named};
        if let iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event
            && Self::input_focused(&tree.children[0])
        {
            let msg = match key.as_ref() {
                Key::Named(Named::Enter | Named::F3) if modifiers.shift() => {
                    Some(ResponseMsg::SearchPrev)
                }
                Key::Named(Named::Enter | Named::F3) => Some(ResponseMsg::SearchNext),
                Key::Named(Named::Escape) => Some(ResponseMsg::SearchClose),
                Key::Character(c) if c.eq_ignore_ascii_case("f") && modifiers.command() => {
                    Some(ResponseMsg::SearchOpen)
                }
                _ => None,
            };
            if let Some(msg) = msg {
                shell.publish(Message::Response(msg));
                shell.capture_event();
                return;
            }
        }
        self.input.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'_>,
        cursor: iced::advanced::mouse::Cursor,
        viewport: &iced::Rectangle,
        renderer: &iced::Renderer,
    ) -> iced::advanced::mouse::Interaction {
        self.input
            .as_widget()
            .mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &iced::advanced::widget::Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &iced::advanced::renderer::Style,
        layout: iced::advanced::Layout<'_>,
        cursor: iced::advanced::mouse::Cursor,
        viewport: &iced::Rectangle,
    ) {
        self.input.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }
}

/// Inline image preview: a decoded handle in an interactive viewer (wheel to
/// zoom, drag to pan) with the format, dimensions and size above it.
fn image_view<'a>(
    resp: &'a HttpResponse,
    image: &'a crate::services::image::DecodedImage,
) -> Element<'a, Message> {
    let save_action: Element<'a, Message> = if resp.binary_data.is_some() {
        save_text_button()
    } else {
        Space::new().width(0).into()
    };
    let header = row![
        text(format!(
            "{} · {} × {} px · {}",
            image.format,
            image.width,
            image.height,
            human_bytes(resp.body_size),
        ))
        .size(TEXT_CAPTION)
        .color(Palette::text_subtle()),
        Space::new().width(Length::Fill),
        save_action,
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let viewer = image_widget::viewer(image.handle.clone())
        .content_fit(ContentFit::ScaleDown)
        .width(Length::Fill)
        .height(Length::Fill);
    container(column![header, viewer].spacing(4).height(Length::Fill))
        .padding([8, 12])
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Compact "Save" action matching the toolbar's Copy button. Writes the
/// response body — HTML source, JSON, text — to a file chosen by the user.
fn save_text_button() -> Element<'static, Message> {
    text_action_button("Save", Message::Response(ResponseMsg::SaveBody))
}

/// Renders the HTML body in the system browser via a temp file, so a page
/// gets a real engine and real CSS/scripts without one being linked into the
/// app.
fn open_in_browser_button() -> Element<'static, Message> {
    text_action_button(
        "Open in browser",
        Message::Response(ResponseMsg::OpenBodyInBrowser),
    )
}

/// Compact text action matching the toolbar's Copy button style.
fn text_action_button(label: &'static str, msg: Message) -> Element<'static, Message> {
    button(text(label).size(TEXT_SM).color(Palette::text_muted()))
        .on_press(msg)
        .style(|_t, status| {
            let hovered = matches!(status, iced::widget::button::Status::Hovered);
            iced::widget::button::Style {
                background: if hovered {
                    Some(Background::Color(Palette::hover()))
                } else {
                    None
                },
                text_color: Palette::text_muted(),
                border: Border {
                    radius: 6.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .padding([4, 8])
        .into()
}

/// Formats a byte count as a short human-readable size.
fn human_bytes(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn binary_view(resp: &HttpResponse) -> Element<'static, Message> {
    let is_pdf = resp.headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("content-type")
            && value.to_ascii_lowercase().contains("pdf")
    });
    let is_image = matches!(resp.binary_preview_kind(), BinaryPreviewKind::Image);
    binary_view_with_note(
        resp,
        if is_pdf {
            "PDFs aren't rendered in the app — save the response and open it in your PDF viewer."
        } else if is_image {
            "This image couldn't be previewed in the app. Save it to open it with the right app."
        } else {
            "This response isn't valid text, so it can't be shown in the editor. Save it to open it with the right app."
        },
    )
}

fn binary_view_with_note(resp: &HttpResponse, note: &str) -> Element<'static, Message> {
    let content_type = resp
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.clone())
        .unwrap_or_else(|| "unknown type".to_owned());

    let size_str = if resp.body_size < 1024 {
        format!("{} B", resp.body_size)
    } else if resp.body_size < 1024 * 1024 {
        format!("{:.1} KB", resp.body_size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", resp.body_size as f64 / (1024.0 * 1024.0))
    };

    let title = if matches!(resp.binary_preview_kind(), BinaryPreviewKind::Image) {
        "Image response"
    } else {
        "Binary response"
    };
    let mut content = column![
        text(title)
            .size(TEXT_LG)
            .color(Palette::text())
            .font(ui_font_medium()),
        Space::new().height(4),
        text(format!("{content_type} · {size_str}"))
            .size(TEXT_SM)
            .color(Palette::text_muted()),
        Space::new().height(2),
        text(note.to_owned())
            .size(TEXT_SM)
            .color(Palette::text_subtle()),
    ]
    .align_x(Alignment::Center);

    // Binary bodies (PDFs included) have no inline renderer: offer to save
    // the bytes so they can be opened externally. Only offered while the
    // full body is still in memory; oversized downloads are dropped and the
    // note above says so.
    if resp.binary_data.is_some() {
        content = content.push(Space::new().height(14)).push(
            button(text("Save response…").size(TEXT_SM).color(Palette::text()))
                .on_press(Message::Response(ResponseMsg::SaveBody))
                .style(|_t, status| {
                    let hovered = matches!(status, iced::widget::button::Status::Hovered);
                    iced::widget::button::Style {
                        background: Some(Background::Color(if hovered {
                            Palette::hover()
                        } else {
                            Palette::surface_high()
                        })),
                        text_color: Palette::text(),
                        border: Border {
                            color: Palette::border(),
                            width: 1.0,
                            radius: 6.0.into(),
                        },
                        ..Default::default()
                    }
                })
                .padding([6, 14]),
        );
    }

    container(content)
        .padding([24, 24])
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .into()
}

/// The first sheet as plain text in fixed-width columns: two paragraphs
/// laid out once, where a widget per cell cost a rebuild of every cell on
/// every frame.
fn spreadsheet_view(sheet: &ParsedSheet) -> Element<'_, Message> {
    fn cells(lines: &str, color: iced::Color) -> iced::widget::Text<'_> {
        text(lines).font(mono()).size(TEXT_SM).color(color).wrapping(iced_core::text::Wrapping::None)
    }
    let t = Palette::tokens();
    let toolbar = container(text(sheet.summary.as_str()).size(TEXT_CAPTION).color(t.text_subtle))
        .padding([SPACE_XS, SPACE_LG]);
    let table = column![cells(&sheet.header, t.text), cells(&sheet.body, t.text_muted)].padding([SPACE_XS, SPACE_LG]);
    column![
        toolbar,
        crate::ui::components::scroll::both(t, table)
            .width(Length::Fill)
            .height(Length::Fill),
    ]
    .height(Length::Fill)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::{Id, Operation};
    use iced::{Pixels, Rectangle};
    use iced_runtime::user_interface::{Cache, UserInterface};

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

    fn render_texts(element: Element<'_, Message>) -> Vec<String> {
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

    fn has(texts: &[String], expected: &str) -> bool {
        texts.iter().any(|text| text == expected)
    }

    fn html_tab() -> RequestTabState {
        let body = "<p>Hello <b>world</b></p><ul><li>One</li></ul>";
        let mut tab = RequestTabState::new();
        tab.response = Some(HttpResponse {
            status: 200,
            headers: std::collections::HashMap::from([(
                "Content-Type".to_owned(),
                "text/html; charset=utf-8".to_owned(),
            )]),
            body: body.into(),
            body_size: body.len(),
            ..Default::default()
        });
        tab.set_viewer_content(body.into(), false);
        tab.html_preview = tab
            .response
            .as_ref()
            .and_then(crate::services::format::html_preview_document);
        tab
    }

    #[test]
    fn an_html_response_offers_preview_and_raw_modes_without_a_note() {
        let mut tab = html_tab();
        let preview = render_texts(view(&tab));
        for expected in ["Preview", "Raw", "•"] {
            assert!(
                has(&preview, expected),
                "missing {expected:?} in {}",
                preview.join(" | ")
            );
        }
        assert!(!preview
            .iter()
            .any(|text| text.contains("HTML shown as readable text")));
        assert!(!preview.iter().any(|text| text.contains("Switch to")));

        tab.html_view = HtmlViewMode::Raw;
        let raw = render_texts(view(&tab));
        assert!(has(&raw, "Preview"));
        assert!(has(&raw, "Raw"));
        assert!(!raw.iter().any(|text| text.contains("Raw HTML source")));
        assert!(!raw.iter().any(|text| text.contains("Switch to")));
    }

    #[test]
    fn html_links_resolve_against_the_request_url() {
        let base = Some("https://www.psn.co.id/docs/start?x=1");
        assert_eq!(
            resolve_preview_link("https://x.test/a", base).as_deref(),
            Some("https://x.test/a")
        );
        assert_eq!(
            resolve_preview_link("/login", base).as_deref(),
            Some("https://www.psn.co.id/login")
        );
        assert_eq!(
            resolve_preview_link("next", base).as_deref(),
            Some("https://www.psn.co.id/docs/next")
        );
        assert_eq!(
            resolve_preview_link("?page=2", base).as_deref(),
            Some("https://www.psn.co.id/docs/start?page=2")
        );
        assert_eq!(resolve_preview_link("#top", base), None);
        assert_eq!(resolve_preview_link("javascript:alert(1)", base), None);
        assert_eq!(resolve_preview_link("/login", None), None);
    }

    fn png_bytes() -> Vec<u8> {
        let pixels = image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(pixels)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("encode test png");
        bytes.into_inner()
    }

    #[test]
    fn an_image_preview_renders_its_format_dimensions_and_size() {
        let bytes = png_bytes();
        let image = crate::services::image::decode_preview(&bytes).expect("valid png");
        let mut tab = RequestTabState::new();
        tab.response = Some(HttpResponse {
            status: 200,
            headers: std::collections::HashMap::from([(
                "Content-Type".to_owned(),
                "image/png".to_owned(),
            )]),
            is_binary: true,
            body_size: bytes.len(),
            binary_data: Some(bytes),
            ..Default::default()
        });
        tab.response_preview = ResponsePreview::Image(Ok(image));
        let texts = render_texts(view(&tab));
        assert!(
            texts.iter().any(|text| text.starts_with("PNG · 2 × 2 px")),
            "{}",
            texts.join(" | ")
        );
        assert!(has(&texts, "Save"));
    }

    #[test]
    fn a_failed_image_preview_falls_back_to_the_binary_card() {
        let mut tab = RequestTabState::new();
        tab.response = Some(HttpResponse {
            status: 200,
            headers: std::collections::HashMap::from([(
                "Content-Type".to_owned(),
                "image/png".to_owned(),
            )]),
            is_binary: true,
            body_size: 4,
            binary_data: Some(vec![1, 2, 3, 4]),
            ..Default::default()
        });
        tab.response_preview = ResponsePreview::Image(Err("Couldn't decode this image".into()));
        let texts = render_texts(view(&tab));
        assert!(has(&texts, "Image response"));
        assert!(has(&texts, "Couldn't decode this image"));
        assert!(has(&texts, "Save response…"));
    }
}
