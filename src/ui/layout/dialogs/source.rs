//! Collections from a URL: the Import dialog's URL form, and the Refresh
//! dialog that fetches one again.

use iced::widget::{Space, column, container, row};
use iced::{Element, Length, Padding};

use crate::app::AppState;
use crate::message::{ImportMsg, Message, RefreshMsg, UrlMsg};
use crate::state::source::RefreshPhase;
use crate::ui::theme::{
    LINE_MD, LINE_SM, mono, SPACE_MD, SPACE_XS, TEXT_MD, TEXT_SM, Tokens, ui_font_medium, line,
};
use crate::ui::widgets::font::text;

use super::locations::name_field;
use super::{Dialog, MEDIUM, cancel, confirm, label, note, paragraph, title};

const HEADER_NAME_WIDTH: f32 = 148.0;

/// The URL, one header to send with it, and how the last fetch went.
pub(super) fn url_form<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let form = &state.url_import;
    let send = |msg| Message::Import(ImportMsg::Url(msg));
    let url = name_field(t, "https://api.example.com/openapi.json", &form.url)
        .on_input(move |s| send(UrlMsg::UrlChanged(s)))
        .on_submit(send(UrlMsg::Submitted));
    let header = row![
        name_field(t, "Header", &form.header_name)
            .on_input(move |s| send(UrlMsg::HeaderNameChanged(s)))
            .on_submit(send(UrlMsg::Submitted))
            .width(HEADER_NAME_WIDTH),
        name_field(t, "Bearer {{token}}", &form.header_value)
            .on_input(move |s| send(UrlMsg::HeaderValueChanged(s)))
            .on_submit(send(UrlMsg::Submitted)),
    ]
    .spacing(SPACE_MD);
    let status = match (&form.error, form.fetching) {
        (_, true) => note("Fetching…", t.on_raised.text_muted),
        (Some(error), false) => note(error.as_str(), t.on_raised.status.error),
        (None, false) => note(
            "{{variables}} come from the active environment. Refresh resends a header value only when it uses a {{variable}}.",
            t.on_raised.text_muted,
        ),
    };
    column![label(t, "From a URL"), url, Space::new().height(SPACE_MD), header, status].into()
}

pub(in crate::ui::layout) fn refresh_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let Some(refresh) = &state.refresh else {
        return Space::new().into();
    };
    let collection = state.collections.iter().find(|c| c.id == refresh.collection_id);
    let name = collection.map_or("", |c| c.name.as_str());
    let source = collection.and_then(|c| c.source.as_ref());
    let local_folder = source.and_then(|s| s.local_folder.as_deref());
    let location = local_folder.or_else(|| source.map(|s| s.url.as_str())).unwrap_or("");
    let send = |msg| Message::Import(ImportMsg::Refresh(msg));
    let close = send(RefreshMsg::Closed);
    let fetching = if local_folder.is_some() {
        "Reading the folder…"
    } else {
        "Fetching the latest version…"
    };
    let up_to_date = if local_folder.is_some() {
        "Up to date: the folder hasn't changed since it was last synced."
    } else {
        "Up to date: the source hasn't changed since it was last fetched."
    };
    let (body, footer): (Element<'_, Message>, Vec<Element<'_, Message>>) = match &refresh.phase {
        RefreshPhase::Fetching => (paragraph(t, fetching), vec![cancel(t, "Cancel", close.clone())]),
        RefreshPhase::UpToDate => (
            paragraph(t, up_to_date),
            vec![cancel(t, "Close", close.clone())],
        ),
        RefreshPhase::Failed(error) => (
            text(error.as_str())
                .size(TEXT_MD)
                .line_height(line(LINE_MD))
                .color(t.on_raised.status.error)
                .width(Length::Fill)
                .wrapping(iced_core::text::Wrapping::WordOrGlyph)
                .into(),
            vec![cancel(t, "Close", close.clone())],
        ),
        RefreshPhase::Ready { summary, .. } => {
            let mut body = column![text(summary.counts())
                .size(TEXT_MD)
                .line_height(line(LINE_MD))
                .font(ui_font_medium())
                .color(t.text)
                .width(Length::Fill)
                .wrapping(iced_core::text::Wrapping::WordOrGlyph)];
            for detail in summary.details() {
                body = body.push(
                    text(detail)
                        .size(TEXT_SM)
                        .line_height(line(LINE_SM))
                        .color(t.on_raised.text_muted)
                        .width(Length::Fill)
                        .wrapping(iced_core::text::Wrapping::WordOrGlyph),
                );
            }
            let body = body.push(Space::new().height(SPACE_MD)).push(paragraph(
                t,
                "Requests keep their ids, so open tabs stay linked, and unsaved edits in tabs are kept. Auth, secrets and scripts set here stay.",
            ));
            (
                body.spacing(SPACE_XS).into(),
                vec![cancel(t, "Cancel", close.clone()), confirm(t, "Update collection", send(RefreshMsg::Confirmed))],
            )
        }
    };
    let subtitle = text(location)
        .size(TEXT_SM)
        .line_height(line(LINE_MD))
        .font(mono())
        .color(t.on_raised.text_muted)
        .width(Length::Fill)
        .wrapping(iced_core::text::Wrapping::WordOrGlyph);
    Dialog {
        width: MEDIUM,
        title: title(t, format!("Refresh “{name}”")),
        subtitle: Some(container(subtitle).padding(Padding { top: SPACE_XS, ..Padding::ZERO }).into()),
        body,
        footer,
        dismiss: close,
    }
    .view(t)
}

#[cfg(test)]
mod tests {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::{Id, Operation};
    use iced::{Pixels, Rectangle};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use crate::app::AppState;
    use crate::domain::collection::CollectionSource;
    use crate::state::source::{RefreshPhase, RefreshSummary, SourceRefresh};
    use crate::ui::theme::{LINE_LG, LINE_MD, LINE_SM};

    #[derive(Default)]
    struct Texts(Vec<(String, Rectangle)>);

    impl Operation for Texts {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
            self.0.push((text.to_owned(), bounds));
        }
    }

    fn texts(state: &AppState) -> Vec<(String, Rectangle)> {
        let mut renderer = iced::futures::executor::block_on(
            <iced::Renderer as Headless>::new(crate::ui::theme::ui_font(), Pixels(16.0), Some("tiny-skia")),
        )
        .expect("software renderer");
        let mut ui = UserInterface::build(
            super::refresh_dialog(state),
            iced::Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let mut texts = Texts::default();
        ui.operate(&renderer, &mut texts);
        texts.0
    }

    fn bounds_of<'a>(texts: &'a [(String, Rectangle)], prefix: &str) -> &'a Rectangle {
        &texts
            .iter()
            .find(|(text, _)| text.starts_with(prefix))
            .unwrap_or_else(|| panic!("missing {prefix:?} in {:?}", texts.iter().map(|(t, _)| t).collect::<Vec<_>>()))
            .1
    }

    #[test]
    fn long_refresh_paths_titles_errors_and_details_wrap_inside_the_dialog() {
        let dir = crate::test_support::TempDir::new("source-refresh-wrap");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let long_name = "CollectionWithoutAnySpaces".repeat(8);
        let long_path = format!("/tmp/{}", "very-long-folder-name/".repeat(16));
        let mut collection = rustman_testkit::sample_collection();
        collection.collection.name = long_name.clone();
        collection.collection.source = Some(CollectionSource {
            url: String::new(),
            format: "Bruno collection".into(),
            fetched_at: 0,
            etag: None,
            last_modified: None,
            headers: Vec::new(),
            operations: Default::default(),
            local_folder: Some(long_path.clone()),
        });
        let id = collection.collection.id.clone();
        crate::app::tree::insert_collection(&mut state, collection);
        state.refresh = Some(SourceRefresh {
            collection_id: id.clone(),
            phase: RefreshPhase::Fetching,
            jobs: Default::default(),
        });

        let rendered = texts(&state);
        let title = bounds_of(&rendered, "Refresh “");
        assert!(title.height > LINE_LG, "long title wraps: {title:?}");
        let location = bounds_of(&rendered, &long_path);
        assert!(location.height > LINE_MD, "long path wraps: {location:?}");
        for (text, bounds) in &rendered {
            assert!(
                bounds.x >= 399.5 && bounds.x + bounds.width <= 880.5,
                "{text:?} escaped the 480 px dialog: {bounds:?}"
            );
        }

        let long_error = format!("Couldn't read {}", "very-long-error-segment".repeat(20));
        state.refresh = Some(SourceRefresh {
            collection_id: id.clone(),
            phase: RefreshPhase::Failed(long_error.clone()),
            jobs: Default::default(),
        });
        let rendered = texts(&state);
        let error = bounds_of(&rendered, "Couldn't read ");
        assert!(error.height > LINE_MD, "long error wraps: {error:?}");

        state.refresh = Some(SourceRefresh {
            collection_id: id,
            phase: RefreshPhase::Ready {
                merged: Box::new(rustman_testkit::sample_collection()),
                summary: RefreshSummary {
                    added: vec![long_name],
                    ..RefreshSummary::default()
                },
            },
            jobs: Default::default(),
        });
        let rendered = texts(&state);
        let detail = bounds_of(&rendered, "Added: ");
        assert!(detail.height > LINE_SM, "long changed name wraps: {detail:?}");
    }

    #[test]
    fn the_url_form_every_refresh_phase_and_the_refresh_button_render() {
        let dir = crate::test_support::TempDir::new("source-dialogs");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.import_dialog_open = true;
        state.url_import.url = "https://x.io/openapi.json".into();
        let _ = super::super::import_dialog(&state);
        state.url_import.fetching = true;
        let _ = super::super::import_dialog(&state);
        state.url_import.fetching = false;
        state.url_import.error = Some("The server answered 404 Not Found.".into());
        let _ = super::super::import_dialog(&state);

        let mut collection = rustman_testkit::sample_collection();
        collection.collection.source = Some(CollectionSource {
            url: "https://x.io/openapi.json".into(),
            format: "OpenAPI spec".into(),
            fetched_at: 0,
            etag: None,
            last_modified: None,
            headers: Vec::new(),
            operations: Default::default(),
            local_folder: None,
        });
        let id = collection.collection.id.clone();
        crate::app::tree::insert_collection(&mut state, collection.clone());
        state.sidebar.context_menu = Some(id.clone());
        let _ = crate::ui::sidebar::collections::view(&state);

        let ready = RefreshPhase::Ready {
            merged: Box::new(collection),
            summary: RefreshSummary {
                added: vec!["New".into()],
                ..RefreshSummary::default()
            },
        };
        for phase in [RefreshPhase::Fetching, RefreshPhase::UpToDate, RefreshPhase::Failed("offline".into()), ready] {
            state.refresh = Some(SourceRefresh {
                collection_id: id.clone(),
                phase,
                jobs: Default::default(),
            });
            let _ = super::refresh_dialog(&state);
        }

        let source = state
            .collections
            .iter_mut()
            .find(|c| c.id == id)
            .and_then(|c| c.source.as_mut())
            .unwrap();
        source.url.clear();
        source.local_folder = Some("/tmp/bruno/Shop".into());
        for phase in [RefreshPhase::Fetching, RefreshPhase::UpToDate] {
            state.refresh = Some(SourceRefresh {
                collection_id: id.clone(),
                phase,
                jobs: Default::default(),
            });
            let _ = super::refresh_dialog(&state);
        }
    }
}
