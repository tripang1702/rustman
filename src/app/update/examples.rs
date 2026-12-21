//! Response examples: saving the current response, creating one by hand,
//! opening the read-only view, trying it and deleting it.

use iced::Task;
use rustman_core::domain::collection::{
    ExampleResponse, ResponseExample, SavedRequest, SavedRequestSnapshot,
};
use rustman_core::store::Change;

use crate::app::AppState;
use crate::message::{ExampleMsg, Message, RequestMsg};
use crate::state::examples::{
    CreateExampleDialog, ExampleView, SaveExampleDialog, create_name_input_id, save_name_input_id,
};
use crate::state::tabs::RequestTabState;

pub(super) fn open_save_response(state: &mut AppState) -> Task<Message> {
    let tab = state.tabs.active_tab();
    if !tab.response.as_ref().is_some_and(|r| r.error.is_none()) {
        state.status_message = Some("There is no response to save yet.".to_owned());
        return Task::none();
    }
    let Some((collection_id, request_id)) = tab.saved_as.clone() else {
        state.status_message = Some("Save the request before saving a response example.".to_owned());
        return Task::none();
    };
    let Some(saved) = find_request(&state.requests, &collection_id, &request_id) else {
        state.status_message = Some("Save the request before saving a response example.".to_owned());
        return Task::none();
    };
    let name = unique_name("Example", &saved.examples.iter().map(|e| e.name.as_str()).collect::<Vec<_>>());
    state.save_example_dialog = Some(SaveExampleDialog {
        tab_id: tab.id.clone(),
        name,
    });
    let id = save_name_input_id();
    Task::batch([
        iced::widget::operation::focus(id.clone()),
        iced::widget::operation::select_all(id),
    ])
}

pub(super) fn handle(state: &mut AppState, msg: ExampleMsg) -> Task<Message> {
    match msg {
        ExampleMsg::SaveNameChanged(name) => {
            if let Some(dialog) = state.save_example_dialog.as_mut() {
                dialog.name = name;
            }
        }
        ExampleMsg::SaveConfirmed => return save_response_confirmed(state),
        ExampleMsg::SaveClosed => state.save_example_dialog = None,
        ExampleMsg::CreateOpened { collection_id, request_id } => {
            state.sidebar.context_menu = None;
            let Some(saved) = find_request(&state.requests, &collection_id, &request_id) else {
                return Task::none();
            };
            let names: Vec<&str> = saved.examples.iter().map(|e| e.name.as_str()).collect();
            let name = unique_name("Example", &names);
            state.create_example_dialog = Some(CreateExampleDialog::new(collection_id, request_id, name));
            let id = create_name_input_id();
            return Task::batch([
                iced::widget::operation::focus(id.clone()),
                iced::widget::operation::select_all(id),
            ]);
        }
        ExampleMsg::CreateNameChanged(name) => {
            if let Some(dialog) = state.create_example_dialog.as_mut() {
                dialog.name = name;
            }
        }
        ExampleMsg::CreateStatusChanged(status) => {
            if let Some(dialog) = state.create_example_dialog.as_mut() {
                dialog.status = status;
            }
        }
        ExampleMsg::CreateStatusTextChanged(status_text) => {
            if let Some(dialog) = state.create_example_dialog.as_mut() {
                dialog.status_text = status_text;
            }
        }
        ExampleMsg::CreateHeadersEdited(action) => {
            if let Some(dialog) = state.create_example_dialog.as_mut() {
                dialog.headers.perform(action);
            }
        }
        ExampleMsg::CreateBodyEdited(action) => {
            if let Some(dialog) = state.create_example_dialog.as_mut() {
                dialog.body.perform(action);
            }
        }
        ExampleMsg::CreateConfirmed => return create_confirmed(state),
        ExampleMsg::CreateClosed => state.create_example_dialog = None,
        ExampleMsg::Opened {
            collection_id,
            request_id,
            example_id,
        } => {
            state.collection_page = None;
            state.sidebar.context_menu = None;
            state.example_view = Some(ExampleView {
                collection_id,
                request_id,
                example_id,
            });
        }
        ExampleMsg::Closed => state.example_view = None,
        ExampleMsg::Try => return try_example(state),
        ExampleMsg::TryRequested {
            collection_id,
            request_id,
            example_id,
        } => {
            state.sidebar.context_menu = None;
            state.collection_page = None;
            state.example_view = Some(ExampleView {
                collection_id,
                request_id,
                example_id,
            });
            return try_example(state);
        }
        ExampleMsg::Delete {
            collection_id,
            request_id,
            example_id,
        } => {
            state.sidebar.context_menu = None;
            if state.example_view.as_ref().is_some_and(|view| {
                view.collection_id == collection_id
                    && view.request_id == request_id
                    && view.example_id == example_id
            }) {
                state.example_view = None;
            }
            if let Some(request) = find_request_mut(state, &collection_id, &request_id)
                && let Some(index) = request.examples.iter().position(|e| e.id == example_id)
            {
                request.examples.remove(index);
                let stored = request.clone();
                state.write(vec![Change::PutRequest(Box::new(stored))]);
                state.status_message = Some("Example deleted".to_owned());
            }
        }
    }
    Task::none()
}

fn save_response_confirmed(state: &mut AppState) -> Task<Message> {
    let Some(dialog) = state.save_example_dialog.take() else {
        return Task::none();
    };
    let name = dialog.name.trim().to_owned();
    if name.is_empty() {
        state.save_example_dialog = Some(dialog);
        return Task::none();
    }
    let Some(tab) = state.tabs.tabs.iter().find(|t| t.id == dialog.tab_id) else {
        state.status_message = Some("Nothing saved: the tab was closed".to_owned());
        return Task::none();
    };
    let response = tab.response.as_ref().and_then(ExampleResponse::from_http_response);
    let Some((collection_id, request_id)) = tab.saved_as.clone() else {
        state.status_message = Some("Save the request before saving a response example.".to_owned());
        return Task::none();
    };
    let Some(response) = response else {
        state.status_message = Some("There is no response to save yet.".to_owned());
        return Task::none();
    };
    let Some(request) = find_request_mut(state, &collection_id, &request_id) else {
        state.status_message = Some("The request no longer exists.".to_owned());
        return Task::none();
    };
    let snapshot = SavedRequestSnapshot::from(&*request);
    request
        .examples
        .push(ResponseExample::new(name.clone(), snapshot, response));
    let stored = request.clone();
    state.write(vec![Change::PutRequest(Box::new(stored))]);
    state.status_message = Some(format!("Saved response example “{name}”"));
    Task::none()
}

fn create_confirmed(state: &mut AppState) -> Task<Message> {
    let Some(dialog) = state.create_example_dialog.as_ref() else {
        return Task::none();
    };
    if !dialog.can_confirm() {
        return Task::none();
    }
    let status = dialog.parsed_status().unwrap_or(200);
    let status_text = dialog.status_text.trim().to_owned();
    let headers = dialog.parsed_headers();
    let body = dialog.body.text();
    let name = dialog.name.trim().to_owned();
    let collection_id = dialog.collection_id.clone();
    let request_id = dialog.request_id.clone();
    let response = ExampleResponse {
        status,
        status_text,
        headers,
        size: body.len(),
        body,
        body_is_binary: false,
    };
    state.create_example_dialog = None;
    let Some(request) = find_request_mut(state, &collection_id, &request_id) else {
        state.status_message = Some("The request no longer exists.".to_owned());
        return Task::none();
    };
    let snapshot = SavedRequestSnapshot::from(&*request);
    request
        .examples
        .push(ResponseExample::new(name.clone(), snapshot, response));
    let stored = request.clone();
    state.write(vec![Change::PutRequest(Box::new(stored))]);
    state.status_message = Some(format!("Created example “{name}”"));
    Task::none()
}

fn try_example(state: &mut AppState) -> Task<Message> {
    let Some(view) = state.example_view.clone() else {
        return Task::none();
    };
    let tab = {
        let Some(request) = find_request(&state.requests, &view.collection_id, &view.request_id) else {
            state.example_view = None;
            return Task::none();
        };
        let Some(example) = request.examples.iter().find(|e| e.id == view.example_id) else {
            state.example_view = None;
            return Task::none();
        };
        RequestTabState::from_example(request, &example.request)
    };
    state.collection_page = None;
    state.example_view = None;
    state.tabs.tabs.push(tab);
    state.tabs.active = state.tabs.tabs.len() - 1;
    state.tabs.reveal_active();
    super::request::handle(state, RequestMsg::Send)
}

fn find_request<'a>(
    requests: &'a std::collections::HashMap<String, Vec<SavedRequest>>,
    collection_id: &str,
    request_id: &str,
) -> Option<&'a SavedRequest> {
    requests
        .get(collection_id)?
        .iter()
        .find(|r| r.id == request_id)
}

fn find_request_mut<'a>(state: &'a mut AppState, collection_id: &str, request_id: &str) -> Option<&'a mut SavedRequest> {
    state
        .requests
        .get_mut(collection_id)?
        .iter_mut()
        .find(|r| r.id == request_id)
}

/// "Example 1", "Example 2", … until a name is free in this request.
fn unique_name(base: &str, existing: &[&str]) -> String {
    let taken = |candidate: &str| existing.iter().any(|n| n.eq_ignore_ascii_case(candidate));
    (1..)
        .map(|n| format!("{base} {n}"))
        .find(|candidate| !taken(candidate))
        .expect("an unbounded range always yields a free name")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use iced::widget::text_editor::{Action, Edit, Motion};

    use super::*;
    use crate::domain::collection::Collection;
    use crate::domain::group::Group;
    use crate::domain::request::HttpMethod;
    use crate::domain::response::HttpResponse;
    use crate::message::{ExampleMsg, Message, ResponseMsg};
    use crate::services::storage;
    use crate::state::examples::ExampleView;
    use crate::test_support::{TempDir, serve_once};

    fn app() -> (AppState, TempDir) {
        let dir = TempDir::new("examples");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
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
        storage::create_collection(&state.db(), &collection).unwrap();
        state.collections.push(collection);
        let mut request = SavedRequest::new_in_group("api".into(), None, "List pets".into(), 0);
        request.id = "req".into();
        request.method = HttpMethod::Get;
        request.url = "https://api.example.com/pets".into();
        storage::create_request(&state.db(), &request).unwrap();
        state.requests.insert("api".into(), vec![request]);
        (state, dir)
    }

    fn response(status: u16, status_text: &str, headers: &[(&str, &str)], body: &str) -> HttpResponse {
        HttpResponse {
            status,
            status_text: status_text.into(),
            headers: headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            body: body.into(),
            body_size: body.len(),
            error: None,
            ..HttpResponse::default()
        }
    }

    fn send(state: &mut AppState, msg: Message) {
        let _ = crate::app::update::update(state, msg);
    }

    fn example(state: &mut AppState, msg: ExampleMsg) {
        send(state, Message::Example(msg));
    }

    #[test]
    fn saving_a_response_needs_a_real_response_and_a_saved_request() {
        let (mut state, _dir) = app();
        state.tabs.active_tab_mut().response = Some(response(200, "OK", &[], "ok"));
        send(&mut state, Message::Response(ResponseMsg::SaveExample));
        assert!(state.save_example_dialog.is_none());
        assert_eq!(
            state.status_message.as_deref(),
            Some("Save the request before saving a response example.")
        );

        state.tabs.open_request(&state.requests["api"][0].clone());
        state.tabs.active_tab_mut().response = None;
        send(&mut state, Message::Response(ResponseMsg::SaveExample));
        assert!(state.save_example_dialog.is_none());
        assert_eq!(state.status_message.as_deref(), Some("There is no response to save yet."));

        state.tabs.active_tab_mut().response = Some(HttpResponse {
            error: Some("connection refused".into()),
            ..HttpResponse::default()
        });
        send(&mut state, Message::Response(ResponseMsg::SaveExample));
        assert!(state.save_example_dialog.is_none(), "a failed send is not an example response");
        assert_eq!(state.status_message.as_deref(), Some("There is no response to save yet."));
    }

    #[test]
    fn saving_the_response_attaches_the_snapshot_and_survives_a_reload() {
        let (mut state, dir) = app();
        state.requests.get_mut("api").unwrap()[0].description = "Every pet".into();
        state.tabs.open_request(&state.requests["api"][0].clone());
        state.tabs.active_tab_mut().response = Some(response(
            200,
            "OK",
            &[("X-Trace", "1"), ("Content-Type", "application/json")],
            "{\"pets\":[]}",
        ));

        send(&mut state, Message::Response(ResponseMsg::SaveExample));
        let dialog = state.save_example_dialog.as_ref().expect("the name dialog opens");
        assert_eq!(dialog.name, "Example 1");
        example(&mut state, ExampleMsg::SaveNameChanged("   ".into()));
        example(&mut state, ExampleMsg::SaveConfirmed);
        assert!(state.save_example_dialog.is_some(), "a blank name keeps the dialog open");
        assert!(state.requests["api"][0].examples.is_empty());

        example(&mut state, ExampleMsg::SaveNameChanged("Happy path".into()));
        example(&mut state, ExampleMsg::SaveConfirmed);
        assert!(state.save_example_dialog.is_none());
        let request = &state.requests["api"][0];
        assert_eq!(request.description, "Every pet", "saving an example keeps request metadata");
        let [saved] = request.examples.as_slice() else {
            panic!("one example: {:?}", request.examples)
        };
        assert_eq!(saved.name, "Happy path");
        assert_eq!(
            (saved.request.method.clone(), saved.request.url.as_str()),
            (HttpMethod::Get, "https://api.example.com/pets")
        );
        assert_eq!(
            (saved.response.status, saved.response.status_text.as_str()),
            (200, "OK")
        );
        assert_eq!(
            saved.response.headers,
            [
                ("Content-Type".to_owned(), "application/json".to_owned()),
                ("X-Trace".to_owned(), "1".to_owned()),
            ]
        );
        assert_eq!(saved.response.body, "{\"pets\":[]}");
        assert_eq!(saved.response.size, 11);

        let stored = storage::get_requests(&state.db(), "api").unwrap();
        assert_eq!(stored[0].examples.len(), 1);
        assert_eq!(stored[0].examples[0].name, "Happy path");
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(reloaded.requests["api"][0].examples[0].name, "Happy path");
        assert_eq!(reloaded.requests["api"][0].description, "Every pet");
    }

    #[test]
    fn creating_examples_by_hand_uses_the_typed_fields_and_numbers_default_names() {
        let (mut state, _dir) = app();
        example(
            &mut state,
            ExampleMsg::CreateOpened {
                collection_id: "api".into(),
                request_id: "req".into(),
            },
        );
        let dialog = state.create_example_dialog.as_ref().expect("dialog opens");
        assert_eq!(dialog.name, "Example 1");
        example(&mut state, ExampleMsg::CreateConfirmed);
        assert!(state.create_example_dialog.is_none());
        assert_eq!(state.requests["api"][0].examples[0].name, "Example 1");
        assert_eq!(state.requests["api"][0].examples[0].response.status, 200);
        assert_eq!(
            state.requests["api"][0].examples[0].response.headers,
            [("Content-Type".to_owned(), "application/json".to_owned())]
        );

        example(
            &mut state,
            ExampleMsg::CreateOpened {
                collection_id: "api".into(),
                request_id: "req".into(),
            },
        );
        assert_eq!(
            state.create_example_dialog.as_ref().unwrap().name,
            "Example 2",
            "taken default names are skipped"
        );
        example(&mut state, ExampleMsg::CreateNameChanged("Hand made".into()));
        example(&mut state, ExampleMsg::CreateStatusChanged("201".into()));
        example(&mut state, ExampleMsg::CreateStatusTextChanged("Created".into()));
        example(
            &mut state,
            ExampleMsg::CreateHeadersEdited(Action::Move(Motion::DocumentEnd)),
        );
        example(
            &mut state,
            ExampleMsg::CreateHeadersEdited(Action::Edit(Edit::Paste(Arc::new(
                "\nX-Trace: 1".into(),
            )))),
        );
        example(
            &mut state,
            ExampleMsg::CreateBodyEdited(Action::Edit(Edit::Paste(Arc::new("{\"created\":true}".into())))),
        );
        example(&mut state, ExampleMsg::CreateConfirmed);

        let saved = &state.requests["api"][0].examples[1];
        assert_eq!(saved.name, "Hand made");
        assert_eq!(
            (saved.response.status, saved.response.status_text.as_str()),
            (201, "Created")
        );
        assert_eq!(
            saved.response.headers,
            [
                ("Content-Type".to_owned(), "application/json".to_owned()),
                ("X-Trace".to_owned(), "1".to_owned()),
            ]
        );
        assert_eq!(saved.response.body, "{\"created\":true}");
        assert_eq!(saved.response.size, saved.response.body.len());
        assert_eq!(saved.request.url, "https://api.example.com/pets");

        let stored = storage::get_requests(&state.db(), "api").unwrap();
        assert_eq!(stored[0].examples.len(), 2);
    }

    #[test]
    fn opening_and_closing_an_example_shows_its_read_only_view() {
        let (mut state, _dir) = app();
        example(
            &mut state,
            ExampleMsg::CreateOpened {
                collection_id: "api".into(),
                request_id: "req".into(),
            },
        );
        example(&mut state, ExampleMsg::CreateConfirmed);
        let example_id = state.requests["api"][0].examples[0].id.clone();
        state.sidebar.context_menu = Some("req".into());

        example(
            &mut state,
            ExampleMsg::Opened {
                collection_id: "api".into(),
                request_id: "req".into(),
                example_id: example_id.clone(),
            },
        );
        assert_eq!(
            state.example_view,
            Some(ExampleView {
                collection_id: "api".into(),
                request_id: "req".into(),
                example_id: example_id.clone(),
            })
        );
        assert!(state.sidebar.context_menu.is_none());

        example(&mut state, ExampleMsg::Closed);
        assert!(state.example_view.is_none());
    }

    #[test]
    fn trying_an_example_sends_a_copy_in_an_unlinked_tab_with_its_scope() {
        let (mut state, _dir) = app();
        let folder = Group::new("api".into(), true, "Pets".into(), 0);
        let folder_id = folder.id.clone();
        storage::create_group(&state.db(), &folder).unwrap();
        state.groups.push(folder);
        let (url, server) = serve_once(
            &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..],
        );
        {
            let request = &mut state.requests.get_mut("api").unwrap()[0];
            request.group_id = Some(folder_id.clone());
            request.method = HttpMethod::Post;
            request.url = url.clone();
            request.body_type = crate::domain::request::BodyType::Text;
            request.body = "snapshot body".into();
        }
        example(
            &mut state,
            ExampleMsg::CreateOpened {
                collection_id: "api".into(),
                request_id: "req".into(),
            },
        );
        example(&mut state, ExampleMsg::CreateConfirmed);
        let example_id = state.requests["api"][0].examples[0].id.clone();
        // The saved request moves on; Try must send the example's snapshot.
        state.requests.get_mut("api").unwrap()[0].url = "http://127.0.0.1:1/never".into();

        let task = crate::app::update::update(
            &mut state,
            Message::Example(ExampleMsg::TryRequested {
                collection_id: "api".into(),
                request_id: "req".into(),
                example_id,
            }),
        );
        crate::app::settle(&mut state, task);

        assert_eq!(state.tabs.tabs.len(), 2, "the original tab stays");
        let tab = state.tabs.active_tab();
        assert_eq!(tab.saved_as, None, "Try never overwrites the saved request");
        assert!(!tab.modified);
        assert_eq!(tab.scope_collection_id.as_deref(), Some("api"));
        assert_eq!(tab.saved_group_id.as_deref(), Some(folder_id.as_str()));
        assert_eq!(tab.url, url);
        assert_eq!(tab.body_editor.content(), "snapshot body");
        let response = tab.response.as_ref().expect("the snapshot was sent");
        assert_eq!(response.error, None);
        assert_eq!(response.body, "ok");
        assert!(state.example_view.is_none());
        assert_eq!(
            state.requests["api"][0].url, "http://127.0.0.1:1/never",
            "the saved request is left alone"
        );
        let wire = server.join().unwrap();
        assert!(wire.starts_with("POST / HTTP/1.1"), "{wire}");
        assert!(wire.ends_with("\r\n\r\nsnapshot body"), "{wire}");
    }

    #[test]
    fn deleting_an_example_closes_only_its_own_view_and_persists() {
        let (mut state, _dir) = app();
        for _ in 0..2 {
            example(
                &mut state,
                ExampleMsg::CreateOpened {
                    collection_id: "api".into(),
                    request_id: "req".into(),
                },
            );
            example(&mut state, ExampleMsg::CreateConfirmed);
        }
        let first = state.requests["api"][0].examples[0].id.clone();
        let second = state.requests["api"][0].examples[1].id.clone();
        state.example_view = Some(ExampleView {
            collection_id: "api".into(),
            request_id: "req".into(),
            example_id: first.clone(),
        });

        example(
            &mut state,
            ExampleMsg::Delete {
                collection_id: "other".into(),
                request_id: "req".into(),
                example_id: first.clone(),
            },
        );
        assert!(
            state.example_view.is_some(),
            "a delete elsewhere leaves this example open"
        );
        assert_eq!(state.requests["api"][0].examples.len(), 2, "nothing was deleted");

        example(
            &mut state,
            ExampleMsg::Delete {
                collection_id: "api".into(),
                request_id: "req".into(),
                example_id: second,
            },
        );
        assert!(state.example_view.is_some(), "deleting another example keeps the view");
        assert_eq!(state.requests["api"][0].examples.len(), 1);

        example(
            &mut state,
            ExampleMsg::Delete {
                collection_id: "api".into(),
                request_id: "req".into(),
                example_id: first,
            },
        );
        assert!(state.example_view.is_none());
        assert!(state.requests["api"][0].examples.is_empty());
        assert_eq!(state.status_message.as_deref(), Some("Example deleted"));
        let stored = storage::get_requests(&state.db(), "api").unwrap();
        assert!(stored[0].examples.is_empty());
    }
}
