use iced::Task;

use crate::app::AppState;
use crate::jobs::JobKind;
use crate::message::{Message, SseMsg};

pub(super) fn handle(state: &mut AppState, msg: SseMsg) -> Task<Message> {
    match msg {
        SseMsg::Event {
            tab_id,
            generation,
            event,
        } => {
            let Some(tab) = state.tabs.get_mut(&tab_id) else {
                return Task::none();
            };
            if !is_current(tab, generation) {
                return Task::none();
            }
            tab.append_sse_text(&event.to_string());
        }
        SseMsg::Error {
            tab_id,
            generation,
            error,
        } => {
            let Some(tab) = state.tabs.get_mut(&tab_id) else {
                return Task::none();
            };
            if !is_current(tab, generation) {
                return Task::none();
            }
            let body = tab.response.as_ref().map_or("", |r| r.body.as_str());
            let separator = if body.is_empty() || body.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            let notice = format!("{separator}[SSE error: {error}]\n");
            tab.append_sse_text(&notice);
            tab.sse.stop();
            tab.is_loading = false;
        }
        SseMsg::Closed {
            tab_id,
            generation,
        } => {
            let Some(tab) = state.tabs.get_mut(&tab_id) else {
                return Task::none();
            };
            if !is_current(tab, generation) {
                return Task::none();
            }
            tab.sse.stop();
            tab.is_loading = false;
        }
    }
    Task::none()
}

fn is_current(tab: &crate::state::tabs::RequestTabState, generation: u64) -> bool {
    tab.sse.active
        && tab.sse.generation == generation
        && tab.jobs.is_current(JobKind::Request, generation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::response::HttpResponse;
    use crate::message::{AppMsg, Message, SseMsg};
    use crate::services::http::SseEvent;
    use crate::test_support::TempDir;

    fn opened_state() -> (AppState, u64) {
        let dir = TempDir::new("sse-update");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab_mut();
        let (generation, _) = tab.jobs.start(JobKind::Request);
        tab.sse.begin(generation);
        let tab_id = tab.id.clone();
        let response = HttpResponse {
            status: 200,
            status_text: "OK".into(),
            headers: std::collections::HashMap::from([(
                "content-type".into(),
                "text/event-stream".into(),
            )]),
            ..Default::default()
        };
        let _ = crate::app::update::update(
            &mut state,
            Message::App(AppMsg::SseOpened {
                generation,
                tab_id,
                response: Box::new(response),
            }),
        );
        (state, generation)
    }

    fn event(data: &str) -> SseEvent {
        SseEvent {
            event: Some("tick".into()),
            id: Some("7".into()),
            data: data.into(),
        }
    }

    #[test]
    fn opening_keeps_loading_and_renders_the_streamed_body() {
        let (mut state, generation) = opened_state();
        let tab = state.tabs.active_tab();
        assert!(tab.sse.active && tab.is_loading);
        let response = tab.response.as_ref().expect("headers are shown at once");
        assert_eq!((response.status, response.body.as_str()), (200, ""));
        assert_eq!(tab.sse.generation, generation);
        let tab_id = tab.id.clone();

        let _ = crate::app::update::update(
            &mut state,
            Message::Sse(SseMsg::Event {
                tab_id,
                generation,
                event: event("hello"),
            }),
        );
        let tab = state.tabs.active_tab();
        assert!(tab.is_loading && tab.sse.active, "the stream is still open");
        let response = tab.response.as_ref().unwrap();
        assert_eq!(response.body, "event: tick\nid: 7\ndata: hello\n\n");
        assert_eq!(response.body_size, response.body.len());
        assert_eq!(tab.viewer_full, response.body);
        assert_eq!(tab.response_view.as_ref().unwrap().size.as_deref(), Some("31 B"));
        assert_eq!(tab.response_editor.content(), response.body);
        assert!(!state.session_dirty, "streamed body is transient");
    }

    #[test]
    fn closing_or_aborting_stops_the_stream_and_a_late_event_is_ignored() {
        let (mut state, generation) = opened_state();
        let tab_id = state.tabs.active_tab().id.clone();
        let _ = crate::app::update::update(
            &mut state,
            Message::Sse(SseMsg::Closed {
                tab_id: tab_id.clone(),
                generation,
            }),
        );
        let tab = state.tabs.active_tab();
        assert!(!tab.sse.active && !tab.is_loading);
        let _ = crate::app::update::update(
            &mut state,
            Message::Sse(SseMsg::Event {
                tab_id: tab_id.clone(),
                generation,
                event: event("late"),
            }),
        );
        assert_eq!(state.tabs.active_tab().response.as_ref().unwrap().body, "");

        let (mut state, generation) = opened_state();
        let aborted_tab = state.tabs.active_tab().id.clone();
        let _ = crate::app::update::update(
            &mut state,
            Message::Request(crate::message::RequestMsg::Abort),
        );
        let tab = state.tabs.active_tab();
        assert!(!tab.sse.active && !tab.is_loading);
        let _ = crate::app::update::update(
            &mut state,
            Message::Sse(SseMsg::Event {
                tab_id: aborted_tab,
                generation,
                event: event("after abort"),
            }),
        );
        assert_eq!(state.tabs.active_tab().response.as_ref().unwrap().body, "");
    }

    #[test]
    fn a_stream_error_is_shown_inline_and_ends_the_stream() {
        let (mut state, generation) = opened_state();
        let tab_id = state.tabs.active_tab().id.clone();
        let _ = crate::app::update::update(
            &mut state,
            Message::Sse(SseMsg::Event {
                tab_id: tab_id.clone(),
                generation,
                event: event("before"),
            }),
        );
        let _ = crate::app::update::update(
            &mut state,
            Message::Sse(SseMsg::Error {
                tab_id,
                generation,
                error: "Connection failed: reset".into(),
            }),
        );
        let tab = state.tabs.active_tab();
        assert!(!tab.sse.active && !tab.is_loading);
        let body = &tab.response.as_ref().unwrap().body;
        assert!(body.ends_with("[SSE error: Connection failed: reset]\n"), "{body:?}");
        assert!(body.contains("data: before"));
    }

    #[test]
    fn events_route_to_a_background_tab_and_older_sends_are_ignored() {
        let (mut state, generation) = opened_state();
        let active = state.tabs.active_tab().id.clone();
        state.tabs.tabs.push(crate::state::tabs::RequestTabState::new());
        state.tabs.active = state.tabs.tabs.len() - 1;
        let _ = crate::app::update::update(
            &mut state,
            Message::Sse(SseMsg::Event {
                tab_id: active.clone(),
                generation: generation + 1,
                event: event("stale"),
            }),
        );
        let tab = state.tabs.tabs.iter().find(|t| t.id == active).unwrap();
        assert_eq!(tab.response.as_ref().unwrap().body, "");
        let _ = crate::app::update::update(
            &mut state,
            Message::Sse(SseMsg::Event {
                tab_id: active.clone(),
                generation,
                event: event("background"),
            }),
        );
        let tab = state.tabs.tabs.iter().find(|t| t.id == active).unwrap();
        assert_eq!(
            tab.response.as_ref().unwrap().body,
            "event: tick\nid: 7\ndata: background\n\n"
        );
        assert!(state.tabs.active_tab().id != active, "the other tab stayed active");
    }
}
