use futures_util::SinkExt as _;
use iced::event::{self, Event};
use iced::{Subscription, keyboard, window};

use crate::{
    message::{Message, PaletteMsg, RequestMsg, ResponseMsg, SseMsg, WsMsg},
    services::websocket,
    state::tabs::SseReceiverSlot,
};

use super::AppState;

pub(crate) fn subscription(state: &AppState) -> Subscription<Message> {
    let keys: KeyListener = if state.modal_open() { window_keys } else { global_keys };
    let global = event::listen_with(keys);
    let kbd = if state.palette_open {
        Subscription::batch([global, event::listen_with(palette_keys)])
    } else {
        global
    };

    // Plain iced::widget::text_input has no built-in Tab-to-next-field
    // handling in this version, so it's wired here as a global listener —
    // except while a code editor has focus, where Tab must stay a code
    // editor's own indent/Tab handling instead of hopping focus away.
    // `event::listen_with` takes a plain fn pointer (no captured state), so
    // that exclusion is done by only including the subscription at all.
    // See `AppState::any_visible_code_editor_focused` for why this checks
    // only the currently-visible editor(s), not every editor unconditionally.
    let code_editor_focused = state.any_visible_code_editor_focused();
    let completion_open = state.tabs.active_tab().completion.is_some();

    let ws_subs: Vec<_> = state
        .tabs
        .tabs
        .iter()
        .filter(|t| t.ws.connecting || t.ws.connected)
        .map(|t| {
            Subscription::run_with(
                WsConn {
                    tab_id: t.id.clone(),
                    url: t.ws.url.clone(),
                    tls: state.tls_options,
                    timeout: state.request_timeout(),
                    proxy: state.proxy_for_collection(
                        t.saved_as
                            .as_ref()
                            .map(|(collection, _)| collection.as_str())
                            .or(t.scope_collection_id.as_deref()),
                    ),
                },
                ws_stream,
            )
        })
        .collect();

    let sse_subs: Vec<_> = state
        .tabs
        .tabs
        .iter()
        .filter(|t| t.sse.active)
        .map(|t| {
            Subscription::run_with(
                SseConn {
                    tab_id: t.id.clone(),
                    generation: t.sse.generation,
                    receiver: t.sse.receiver_slot(),
                },
                sse_stream,
            )
        })
        .collect();

    // Modifier changes are rare (a Shift press, not every key), and knowing
    // Shift is what lets a click extend a text selection — see
    // `update::shift_click_extends_selection`.
    let mut all = vec![kbd, event::listen_with(modifier_changes)];

    // A running collection run streams each completed request as it lands so
    // the dialog fills its table while the run is still going.
    if state.runner.is_active()
        && let Some(receiver) = state.runner.receiver.clone()
    {
        all.push(Subscription::run_with(
            RunnerConn {
                generation: state.runner.generation,
                receiver,
            },
            runner_stream,
        ));
    }

    // Autosave only while there is actually something new to save.
    //
    // This timer used to run unconditionally and `persist_session` re-serialised
    // every tab on each tick — including a full `content()` copy of all four
    // code editors per tab — plus a SQLite write, every 3 seconds forever, even
    // with the app sitting completely idle. Gating on the dirty flag lets a
    // quiescent app go genuinely idle. `AppMsg::WindowCloseRequested` still
    // persists on exit, so nothing is lost by not polling.
    if state.session_dirty {
        all.push(
            iced::time::every(std::time::Duration::from_millis(250))
                .map(|_| Message::App(crate::message::AppMsg::AutoSaveSession)),
        );
    }
    if let Some(store) = &state.store {
        all.push(store.failures());
    }
    if !code_editor_focused && !completion_open {
        all.push(event::listen_with(tab_key));
    }
    // While a collections-tree row is pressed or dragged, make sure the
    // gesture ends: the row widget reports the release itself, but this also
    // catches one it can't see (the row left the tree mid-drag, an overlay
    // swallowed the release, a press arrives while a drag still looks
    // active), and Escape / losing window focus abandon it. Only subscribed
    // during the gesture, so idle input costs nothing.
    if state.sidebar.drag.is_some() {
        all.push(event::listen_with(tree_drag_events));
    }
    // Only the loading pane's "1.2 s" counter needs rebuilding: its progress
    // bar animates itself, a background tab's request shows nothing, and an
    // open SSE stream already shows its response.
    let active = state.tabs.active_tab();
    if active.is_loading && active.response.is_none() {
        all.push(
            iced::time::every(std::time::Duration::from_millis(100))
                .map(|_| Message::App(crate::message::AppMsg::SpinnerTick)),
        );
    }
    all.push(
        iced::window::resize_events()
            .map(|(_, size)| Message::Window(crate::message::WindowMsg::Resized(size))),
    );
    all.extend(ws_subs);
    all.extend(sse_subs);
    Subscription::batch(all)
}

/// Identity + inputs for a tab's WebSocket subscription. `Hash` drives subscription
/// identity, so the stream is kept alive while a tab stays connected.
#[derive(Hash)]
struct WsConn {
    tab_id: String,
    url: String,
    tls: crate::services::http::TlsOptions,
    timeout: std::time::Duration,
    proxy: crate::domain::proxy::ResolvedProxy,
}

fn ws_stream(conn: &WsConn) -> impl iced::futures::Stream<Item = Message> + use<> {
    let url = conn.url.clone();
    let tab_id = conn.tab_id.clone();
    let tls = conn.tls;
    let timeout = conn.timeout;
    let proxy = conn.proxy.clone();
    iced::stream::channel(
        256,
        move |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
            use crate::services::websocket::WsEvent;
            match websocket::connect(url, tls, timeout, proxy).await {
                Ok((handle, mut rx)) => {
                    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<String>(64);
                    let _ = output
                        .send(Message::WebSocket(WsMsg::Handshake {
                            tab_id: tab_id.clone(),
                            sender: out_tx,
                        }))
                        .await;
                    loop {
                        tokio::select! {
                            msg = out_rx.recv() => {
                                match msg {
                                    Some(m) => handle.send_text(m).await,
                                    None => break,
                                }
                            }
                            event = rx.recv() => {
                                match event {
                                    Some(WsEvent::Text { text, truncated }) => {
                                        let _ = output.send(Message::WebSocket(WsMsg::TextFrame { tab_id: tab_id.clone(), text, truncated })).await;
                                    }
                                    Some(WsEvent::Binary { len, head }) => {
                                        let _ = output.send(Message::WebSocket(WsMsg::BinaryFrame { tab_id: tab_id.clone(), len, head })).await;
                                    }
                                    Some(WsEvent::Disconnected) | None => {
                                        let _ = output.send(Message::WebSocket(WsMsg::Disconnected { tab_id: tab_id.clone() })).await;
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    let _ = output.send(Message::WebSocket(WsMsg::Error { tab_id, error: e })).await;
                }
            }
        },
    )
}

/// Identity + inputs for a tab's live SSE stream. `Hash` drives subscription
/// identity, keyed by the tab and request generation rather than the receiver
/// slot, so a new send always starts a fresh subscription.
struct SseConn {
    tab_id: String,
    generation: u64,
    receiver: SseReceiverSlot,
}

impl std::hash::Hash for SseConn {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.tab_id.hash(state);
        self.generation.hash(state);
    }
}

fn sse_stream(conn: &SseConn) -> impl iced::futures::Stream<Item = Message> + use<> {
    let tab_id = conn.tab_id.clone();
    let generation = conn.generation;
    let receiver = conn.receiver.clone();
    iced::stream::channel(
        64,
        move |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
            let Some(mut events) = receiver.lock().ok().and_then(|mut slot| slot.take()) else {
                let _ = output
                    .send(Message::Sse(SseMsg::Closed { tab_id, generation }))
                    .await;
                return;
            };
            loop {
                match events.recv().await {
                    Some(Ok(event)) => {
                        let message = Message::Sse(SseMsg::Event {
                            tab_id: tab_id.clone(),
                            generation,
                            event,
                        });
                        if output.send(message).await.is_err() {
                            return;
                        }
                    }
                    Some(Err(error)) => {
                        let _ = output
                            .send(Message::Sse(SseMsg::Error {
                                tab_id,
                                generation,
                                error,
                            }))
                            .await;
                        return;
                    }
                    None => break,
                }
            }
            let _ = output
                .send(Message::Sse(SseMsg::Closed { tab_id, generation }))
                .await;
        },
    )
}

/// Identity + input for the collection runner's progress stream, keyed by the
/// run generation so every run gets a fresh subscription.
struct RunnerConn {
    generation: u64,
    receiver: crate::state::runner::RunnerReceiver,
}

impl std::hash::Hash for RunnerConn {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.generation.hash(state);
    }
}

fn runner_stream(conn: &RunnerConn) -> impl iced::futures::Stream<Item = Message> + use<> {
    let generation = conn.generation;
    let receiver = conn.receiver.clone();
    iced::stream::channel(
        256,
        move |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
            let Some(mut outcomes) = receiver.lock().ok().and_then(|mut slot| slot.take()) else {
                return;
            };
            while let Some(outcome) = outcomes.recv().await {
                let message = Message::Runner(crate::message::RunnerMsg::Progress {
                    generation,
                    outcome: Box::new(outcome),
                });
                if output.send(message).await.is_err() {
                    return;
                }
            }
        },
    )
}

fn modifier_changes(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    match event {
        Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
            Some(Message::ModifiersChanged(modifiers))
        }
        // Modifiers released while another window had focus never arrive:
        // forget them, or Shift would look stuck after an Alt+Tab.
        Event::Window(window::Event::Unfocused) => {
            Some(Message::ModifiersChanged(keyboard::Modifiers::empty()))
        }
        _ => None,
    }
}

/// Gesture-ending events for an in-progress tree press/drag (see above).
/// Looks at captured events too: a release is a release no matter which
/// widget consumed it.
fn tree_drag_events(event: Event, _status: event::Status, _window: window::Id) -> Option<Message> {
    use crate::message::SidebarMsg;
    match event {
        Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left))
        | Event::Touch(iced::touch::Event::FingerLifted { .. }) => {
            Some(Message::Sidebar(SidebarMsg::ItemDragStray { pressed: false }))
        }
        Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)) => {
            Some(Message::Sidebar(SidebarMsg::ItemDragStray { pressed: true }))
        }
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Escape),
            ..
        })
        | Event::Window(window::Event::Unfocused)
        | Event::Touch(iced::touch::Event::FingerLost { .. }) => {
            Some(Message::Sidebar(SidebarMsg::ItemDragCancel))
        }
        _ => None,
    }
}

fn tab_key(event: Event, _status: event::Status, _window_id: window::Id) -> Option<Message> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    if key != keyboard::Key::Named(keyboard::key::Named::Tab)
        || modifiers.command()
        || modifiers.alt()
    {
        return None;
    }
    let msg = if modifiers.shift() {
        crate::message::AppMsg::FocusPreviousField
    } else {
        crate::message::AppMsg::FocusNextField
    };
    Some(Message::App(msg))
}

type KeyListener = fn(Event, event::Status, window::Id) -> Option<Message>;

/// The only key handling under a modal: the modal's own widgets take the
/// keys, and the window can still be closed.
fn window_keys(event: Event, _status: event::Status, window_id: window::Id) -> Option<Message> {
    matches!(event, Event::Window(window::Event::CloseRequested))
        .then_some(Message::App(crate::message::AppMsg::WindowCloseRequested(window_id)))
}

fn global_keys(event: Event, status: event::Status, window_id: window::Id) -> Option<Message> {
    if let Event::Window(window::Event::CloseRequested) = event {
        return window_keys(event, status, window_id);
    }
    // A widget took the key: a field being typed in, or the key guard.
    if status == event::Status::Captured {
        return None;
    }
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };

    match key.as_ref() {
        keyboard::Key::Character("p") if modifiers.command() => {
            Some(Message::Palette(PaletteMsg::Open))
        }
        keyboard::Key::Character("t") if modifiers.command() => {
            Some(Message::Request(RequestMsg::NewTab))
        }
        keyboard::Key::Character("w") if modifiers.command() => {
            Some(Message::Request(RequestMsg::CloseCurrentTab))
        }
        keyboard::Key::Character("e") if modifiers.command() => {
            Some(Message::Request(RequestMsg::ExportCurl))
        }
        // Import a curl/HTTPie command straight from the clipboard, bypassing
        // text widgets entirely: pasting megabytes into an input freezes
        // iced's shaping for minutes (see `URL_GUARD_LEN`), so huge commands
        // go through here instead of Ctrl+V. Explicit gesture, never polled.
        keyboard::Key::Character("i") if modifiers.command() => {
            Some(Message::Request(RequestMsg::ImportFromClipboard))
        }
        keyboard::Key::Character("f") if modifiers.command() && !modifiers.shift() => {
            Some(Message::Response(ResponseMsg::SearchOpen))
        }
        keyboard::Key::Character("f") if modifiers.command() && modifiers.shift() => {
            Some(Message::Palette(PaletteMsg::Open))
        }
        keyboard::Key::Character("=") if modifiers.command() => {
            Some(Message::Layout(crate::message::LayoutMsg::ZoomIn))
        }
        keyboard::Key::Character("-") if modifiers.command() => {
            Some(Message::Layout(crate::message::LayoutMsg::ZoomOut))
        }
        keyboard::Key::Character("0") if modifiers.command() => {
            Some(Message::Layout(crate::message::LayoutMsg::ZoomReset))
        }
        // Cmd+Enter is handled in key_guard.rs to prevent body editors from inserting a newline.
        keyboard::Key::Character("1") if modifiers.alt() => {
            Some(Message::Request(RequestMsg::SwitchTab(0)))
        }
        keyboard::Key::Character("2") if modifiers.alt() => {
            Some(Message::Request(RequestMsg::SwitchTab(1)))
        }
        keyboard::Key::Character("3") if modifiers.alt() => {
            Some(Message::Request(RequestMsg::SwitchTab(2)))
        }
        keyboard::Key::Character("4") if modifiers.alt() => {
            Some(Message::Request(RequestMsg::SwitchTab(3)))
        }
        keyboard::Key::Character("5") if modifiers.alt() => {
            Some(Message::Request(RequestMsg::SwitchTab(4)))
        }
        keyboard::Key::Character("6") if modifiers.alt() => {
            Some(Message::Request(RequestMsg::SwitchTab(5)))
        }
        keyboard::Key::Character("7") if modifiers.alt() => {
            Some(Message::Request(RequestMsg::SwitchTab(6)))
        }
        keyboard::Key::Character("8") if modifiers.alt() => {
            Some(Message::Request(RequestMsg::SwitchTab(7)))
        }
        keyboard::Key::Character("9") if modifiers.alt() => {
            Some(Message::Request(RequestMsg::SwitchTab(8)))
        }
        // Escape cancels an in-progress sidebar rename, restoring the name
        // captured when the field opened, and closes an open tree-row menu
        // (each a no-op when there is none). A tree drag in progress is
        // cancelled by `tree_drag_events`.
        keyboard::Key::Named(keyboard::key::Named::Escape) => {
            Some(Message::Sidebar(crate::message::SidebarMsg::CancelRename))
        }
        _ => None,
    }
}

fn palette_keys(event: Event, _status: event::Status, _id: window::Id) -> Option<Message> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) = event else {
        return None;
    };
    use keyboard::key::Named;
    match key.as_ref() {
        keyboard::Key::Named(Named::Escape) => Some(Message::Palette(PaletteMsg::Close)),
        keyboard::Key::Named(Named::ArrowDown) => Some(Message::Palette(PaletteMsg::MoveDown)),
        keyboard::Key::Named(Named::ArrowUp) => Some(Message::Palette(PaletteMsg::MoveUp)),
        keyboard::Key::Named(Named::Enter) => Some(Message::Palette(PaletteMsg::Confirm)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use iced::keyboard::{Key, Location, Modifiers, key};

    use super::*;

    fn press(c: &str, modifiers: Modifiers) -> Event {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Character(c.into()),
            modified_key: Key::Character(c.into()),
            physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        })
    }

    fn ctrl_w() -> Event {
        press("w", Modifiers::COMMAND)
    }

    #[test]
    fn a_key_a_field_took_is_not_a_shortcut() {
        let id = window::Id::unique();
        assert!(matches!(
            global_keys(ctrl_w(), event::Status::Ignored, id),
            Some(Message::Request(RequestMsg::CloseCurrentTab))
        ));
        assert!(global_keys(ctrl_w(), event::Status::Captured, id).is_none());
        let close = Event::Window(window::Event::CloseRequested);
        assert!(global_keys(close, event::Status::Captured, id).is_some(), "closing the window always works");
    }

    /// Ctrl+F opens the response find bar unless a widget took it: a focused
    /// code editor captures it for its own search.
    #[test]
    fn ctrl_f_opens_response_search_unless_an_editor_took_it() {
        let id = window::Id::unique();
        let ctrl_f = || press("f", Modifiers::COMMAND);
        assert!(matches!(
            global_keys(ctrl_f(), event::Status::Ignored, id),
            Some(Message::Response(ResponseMsg::SearchOpen))
        ));
        assert!(global_keys(ctrl_f(), event::Status::Captured, id).is_none());
    }

    #[test]
    fn only_a_loading_active_tab_ticks() {
        let dir = crate::test_support::TempDir::new("loading-tick");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.new_tab();
        let idle = subscription(&state).units();
        state.tabs.tabs[0].is_loading = true;
        assert_eq!(subscription(&state).units(), idle, "a background tab's request redraws nothing");
        state.tabs.active_tab_mut().is_loading = true;
        assert_eq!(subscription(&state).units(), idle + 1);
        state.tabs.active_tab_mut().response = Some(Default::default());
        assert_eq!(
            subscription(&state).units(),
            idle,
            "a response shown while loading replaces the spinner"
        );
        state.tabs.active_tab_mut().sse.active = true;
        assert_eq!(
            subscription(&state).units(),
            idle + 1,
            "the live SSE stream subscribes in place of the spinner"
        );
    }

    type SseSender = tokio::sync::mpsc::Sender<Result<crate::services::http::SseEvent, String>>;

    fn sse_events(tab_id: &str, generation: u64) -> (SseConn, SseSender, tokio::runtime::Runtime) {
        use crate::state::tabs::SseState;
        let slot = SseState::default().receiver_slot();
        let (sender, receiver) = tokio::sync::mpsc::channel(4);
        *slot.lock().unwrap() = Some(receiver);
        (
            SseConn {
                tab_id: tab_id.to_owned(),
                generation,
                receiver: slot,
            },
            sender,
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a test runtime"),
        )
    }

    #[test]
    fn the_sse_stream_forwards_events_then_reports_eof() {
        use futures_util::StreamExt;

        let (conn, sender, runtime) = sse_events("tab", 3);
        let messages = runtime.block_on(async {
            sender
                .send(Ok(crate::services::http::SseEvent {
                    event: Some("tick".into()),
                    id: Some("1".into()),
                    data: "hi".into(),
                }))
                .await
                .unwrap();
            drop(sender);
            crate::app::subscription::sse_stream(&conn).collect::<Vec<_>>().await
        });
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert!(matches!(
            &messages[0],
            Message::Sse(SseMsg::Event { tab_id, generation: 3, event })
                if tab_id == "tab" && event.data == "hi"
        ));
        assert!(matches!(
            &messages[1],
            Message::Sse(SseMsg::Closed { tab_id, generation: 3 }) if tab_id == "tab"
        ));
    }

    #[test]
    fn the_sse_stream_reports_a_read_error_without_a_trailing_close() {
        use futures_util::StreamExt;

        let (conn, sender, runtime) = sse_events("tab", 4);
        let messages = runtime.block_on(async {
            sender.send(Err("Connection failed: reset".into())).await.unwrap();
            drop(sender);
            crate::app::subscription::sse_stream(&conn).collect::<Vec<_>>().await
        });
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(matches!(
            &messages[0],
            Message::Sse(SseMsg::Error { tab_id, generation: 4, error })
                if tab_id == "tab" && error == "Connection failed: reset"
        ));
    }

    #[test]
    fn an_empty_sse_slot_closes_immediately_and_identity_ignores_the_slot() {
        use futures_util::StreamExt;
        use std::hash::{Hash, Hasher};

        use crate::state::tabs::SseState;

        let empty = SseConn {
            tab_id: "tab".into(),
            generation: 5,
            receiver: SseState::default().receiver_slot(),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a test runtime");
        let messages = runtime.block_on(async {
            crate::app::subscription::sse_stream(&empty).collect::<Vec<_>>().await
        });
        assert!(matches!(
            messages.as_slice(),
            [Message::Sse(SseMsg::Closed { tab_id, generation: 5 })] if tab_id == "tab"
        ));

        let hash = |conn: &SseConn| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            conn.hash(&mut hasher);
            hasher.finish()
        };
        let other_slot = SseConn {
            tab_id: "tab".into(),
            generation: 5,
            receiver: SseState::default().receiver_slot(),
        };
        assert_eq!(hash(&empty), hash(&other_slot), "a fresh receiver slot is the same subscription");
    }

    #[test]
    fn under_a_modal_only_closing_the_window_gets_through() {
        let id = window::Id::unique();
        for key in [ctrl_w(), press("t", Modifiers::COMMAND), press("i", Modifiers::COMMAND), press("1", Modifiers::ALT)] {
            assert!(window_keys(key, event::Status::Ignored, id).is_none());
        }
        let close = Event::Window(window::Event::CloseRequested);
        assert!(window_keys(close, event::Status::Ignored, id).is_some());
    }
}
