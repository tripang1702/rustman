//! Collection runner dialog updates and its background run.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use iced::Task;
use rustman_core::domain::model::Scripts;
use rustman_core::run::{Runner, SendOptions};
use rustman_core::runner::{
    DataRow, RunControl, RunPlan, RequestOutcome, parse_csv, parse_json_rows, parse_tag_list,
    run_collection,
};
use rustman_core::store::Change;

use crate::app::scripting::Engine;
use crate::app::tree::collection_from_state;
use crate::app::AppState;
use crate::message::{AppMsg, Message, RunnerMsg};
use crate::services::http::ReqwestTransport;
use crate::state::runner::{
    ReportFormat, RunnerFinished, RunnerPhase, RunnerReceiver,
};

pub(super) fn handle(state: &mut AppState, msg: RunnerMsg) -> Task<Message> {
    match msg {
        RunnerMsg::Open => {
            open(state, None);
            Task::none()
        }
        RunnerMsg::OpenCollection(id) => {
            open(state, Some(id));
            Task::none()
        }
        RunnerMsg::Closed => closed(state),
        RunnerMsg::CollectionChanged(id) => {
            if state.runner.is_active() {
                return Task::none();
            }
            if !state.collections.iter().any(|c| c.id == id) {
                return Task::none();
            }
            let selected = request_ids(state, &id).into_iter().collect();
            let runner = &mut state.runner;
            if runner.collection_id.as_deref() != Some(id.as_str()) {
                runner.collection_id = Some(id);
                runner.selected = selected;
                runner.outcomes.clear();
                runner.report = None;
                runner.phase = RunnerPhase::Idle;
                runner.selected_outcome = None;
                runner.error = None;
                runner.cancelled = false;
                runner.env_changed = false;
            }
            Task::none()
        }
        RunnerMsg::RequestToggled(id) => {
            if !state.runner.is_active() && !state.runner.selected.remove(&id) {
                state.runner.selected.insert(id);
            }
            Task::none()
        }
        RunnerMsg::EnvironmentChanged(id) => {
            if !state.runner.is_active() {
                let id = id.filter(|id| state.environments.iter().any(|e| &e.id == id));
                state.runner.environment_id = id;
                state.runner.environment_chosen = true;
            }
            Task::none()
        }
        RunnerMsg::IterationsChanged(value) => {
            if !state.runner.is_active() {
                state.runner.iterations = value;
            }
            Task::none()
        }
        RunnerMsg::PickDataFile => {
            if state.runner.is_active() {
                return Task::none();
            }
            pick_data_file()
        }
        RunnerMsg::DataFilePicked(picked) => {
            if state.runner.is_active() {
                return Task::none();
            }
            let Some(result) = picked else { return Task::none() };
            match result {
                Ok((path, rows)) => {
                    state.runner.data_path = Some(path);
                    state.runner.data_rows = rows;
                    state.runner.data_error = None;
                }
                Err(error) => {
                    state.runner.data_path = None;
                    state.runner.data_rows.clear();
                    state.runner.data_error = Some(error);
                }
            }
            Task::none()
        }
        RunnerMsg::DataFileCleared => {
            if !state.runner.is_active() {
                state.runner.data_path = None;
                state.runner.data_rows.clear();
                state.runner.data_error = None;
            }
            Task::none()
        }
        RunnerMsg::TagsChanged(value) => {
            if !state.runner.is_active() {
                state.runner.tags = value;
            }
            Task::none()
        }
        RunnerMsg::ExcludeTagsChanged(value) => {
            if !state.runner.is_active() {
                state.runner.exclude_tags = value;
            }
            Task::none()
        }
        RunnerMsg::ParallelToggled => {
            if !state.runner.is_active() {
                state.runner.parallel = !state.runner.parallel;
            }
            Task::none()
        }
        RunnerMsg::ConcurrencyChanged(value) => {
            if !state.runner.is_active() {
                state.runner.concurrency = value;
            }
            Task::none()
        }
        RunnerMsg::Run => start_run(state),
        RunnerMsg::Pause => {
            if state.runner.phase == RunnerPhase::Running {
                if let Some(control) = &state.runner.control {
                    control.pause();
                }
                state.runner.phase = RunnerPhase::Paused;
            }
            Task::none()
        }
        RunnerMsg::Resume => {
            if state.runner.phase == RunnerPhase::Paused {
                if let Some(control) = &state.runner.control {
                    control.resume();
                }
                state.runner.phase = RunnerPhase::Running;
            }
            Task::none()
        }
        RunnerMsg::Stop => {
            state.runner.cancel();
            Task::none()
        }
        RunnerMsg::Progress {
            generation,
            outcome,
        } => {
            if generation == state.runner.generation && state.runner.phase.is_active() {
                state.runner.outcomes.push(*outcome);
            }
            Task::none()
        }
        RunnerMsg::Finished {
            generation,
            outcome,
        } => {
            if generation != state.runner.generation {
                return Task::none();
            }
            finish(state, outcome);
            Task::none()
        }
        RunnerMsg::OutcomeSelected(index) => {
            if index < state.runner.outcomes.len() {
                state.runner.selected_outcome = Some(index);
            }
            Task::none()
        }
        RunnerMsg::SaveReport(format) => save_report(state, format),
        RunnerMsg::ReportSaved(result) => {
            match result {
                Ok(path) => {
                    state.runner.error = None;
                    state.status_message = Some(format!("Report saved to {path}"));
                }
                Err(error) => {
                    state.runner.error = Some(format!("Couldn't save the report: {error}"));
                }
            }
            Task::none()
        }
    }
}

fn open(state: &mut AppState, requested: Option<String>) {
    if state.runner.is_active() {
        state.runner.open = true;
        return;
    }
    state.sidebar.context_menu = None;
    state.chrome.open_menu = None;

    let requested = requested.filter(|id| state.collections.iter().any(|c| &c.id == id));
    let current = state
        .runner
        .collection_id
        .clone()
        .filter(|id| state.collections.iter().any(|c| &c.id == id));
    let target = requested.clone().or(current).or_else(|| default_collection_id(state));
    let changed = target != state.runner.collection_id;
    let selection = if requested.is_some() || changed || state.runner.selected.is_empty() {
        target
            .as_deref()
            .map(|id| request_ids(state, id))
            .unwrap_or_default()
            .into_iter()
            .collect()
    } else {
        state.runner.selected.clone()
    };
    let active_env = state.active_env().map(|e| e.id.clone());

    if changed || requested.is_some() {
        state.runner.outcomes.clear();
        state.runner.report = None;
        state.runner.phase = RunnerPhase::Idle;
        state.runner.selected_outcome = None;
        state.runner.cancelled = false;
        state.runner.env_changed = false;
    }
    if !state.runner.environment_chosen {
        state.runner.environment_id = active_env;
        state.runner.environment_chosen = true;
    }
    state.runner.collection_id = target;
    state.runner.selected = selection;
    state.runner.open = true;
    state.runner.error = None;
}

fn closed(state: &mut AppState) -> Task<Message> {
    if state.runner.is_active() {
        // A running collection is cancelled first; the dialog stays up until
        // the run settles so its partial results and env changes land.
        state.runner.cancel();
        return Task::none();
    }
    state.runner.open = false;
    Task::none()
}

fn default_collection_id(state: &AppState) -> Option<String> {
    state
        .tabs
        .active_tab()
        .saved_as
        .as_ref()
        .map(|(id, _)| id.clone())
        .filter(|id| state.collections.iter().any(|c| &c.id == id))
        .or_else(|| state.collections.first().map(|c| c.id.clone()))
}

fn request_ids(state: &AppState, collection_id: &str) -> Vec<String> {
    state
        .collections
        .iter()
        .find(|c| c.id == collection_id)
        .map(|collection| {
            collection_from_state(state, collection)
                .all_requests()
                .into_iter()
                .map(|request| request.id.clone())
                .collect()
        })
        .unwrap_or_default()
}

fn fail(state: &mut AppState, message: impl Into<String>) -> Task<Message> {
    state.runner.error = Some(message.into());
    Task::none()
}

fn start_run(state: &mut AppState) -> Task<Message> {
    if state.runner.is_active() {
        return Task::none();
    }
    state.runner.error = None;

    let Some(collection_id) = state.runner.collection_id.clone() else {
        return fail(state, "Choose a collection to run.");
    };
    let Some(collection) = state.collections.iter().find(|c| c.id == collection_id).cloned() else {
        return fail(state, "That collection no longer exists.");
    };
    let imported = collection_from_state(state, &collection);
    let requests: Vec<_> = imported
        .all_requests()
        .into_iter()
        .filter(|request| state.runner.selected.contains(&request.id))
        .cloned()
        .collect();
    if requests.is_empty() {
        return fail(state, "Select at least one request to run.");
    }

    let iteration_count = match state.runner.iterations.trim() {
        "" => None,
        text => match text.parse::<usize>() {
            Ok(count) if count > 0 => Some(count),
            _ => return fail(state, "Iterations must be a positive whole number."),
        },
    };
    let concurrency = if state.runner.parallel {
        match state.runner.concurrency.trim().parse::<usize>() {
            Ok(count) if count > 0 => count,
            _ => return fail(state, "Concurrency must be a positive whole number."),
        }
    } else {
        1
    };
    if let Some(error) = &state.runner.data_error {
        return fail(state, format!("Fix the data file before running: {error}"));
    }

    let env_id = state
        .runner
        .environment_id
        .clone()
        .filter(|id| state.environments.iter().any(|e| &e.id == id));
    let env = env_id
        .as_ref()
        .and_then(|id| state.environments.iter().find(|e| &e.id == id).cloned());
    let all_environments = state.environments.clone();
    let global_variables = state.global_variables.clone();
    let mut dotenv = BTreeMap::new();
    let vars = state.dotenv_for_collection(&collection);
    if !vars.is_empty() {
        dotenv.insert(collection.id.clone(), vars);
    }
    let global_scripts = Scripts {
        pre_request: state.global_pre_request_editor.text(),
        test: state.global_test_editor.text(),
        ..Scripts::default()
    };
    let global_proxy = state.proxy_settings.resolve();
    let collection_settings = collection.settings_or_default();
    let effective_proxy = collection_settings.proxy.resolve(&global_proxy);
    if let Err(error) = state.http_for_with(&effective_proxy, collection_settings.accept_invalid_certs) {
        return fail(state, format!("Couldn't set up the HTTP client: {error}"));
    }
    let plan = RunPlan {
        collections: vec![imported],
        requests,
        global_scripts,
        global_variables,
        dotenv,
        all_environments,
        runtime: BTreeMap::new(),
        iteration_count,
        data: state.runner.data_rows.clone(),
        concurrency,
        tags: parse_tag_list(&state.runner.tags),
        exclude_tags: parse_tag_list(&state.runner.exclude_tags),
        global_proxy,
    };
    let matched = plan.selected_requests().len();
    if matched == 0 {
        return fail(state, "No requests match the tag filters.");
    }
    let planned_total = matched * plan.iterations();

    let pool = state.http_pool.clone();
    let timeout = state.request_timeout();
    let token_cache = state.token_cache.clone();

    let control = Arc::new(RunControl::new());
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<RequestOutcome>();
    let receiver: RunnerReceiver = Arc::new(Mutex::new(Some(rx)));
    state.runner.begin_run(control.clone(), receiver, planned_total);
    let generation = state.runner.generation;

    let mut env = env;
    Task::perform(
        async move {
            let transport = ReqwestTransport::with_pool_and_token_cache(pool, token_cache);
            let runner = Runner::new(
                transport,
                SendOptions {
                    timeout,
                    ..SendOptions::default()
                },
            );
            let report = run_collection(
                &runner,
                &Engine,
                &plan,
                env.as_mut(),
                control.as_ref(),
                move |outcome| {
                    let _ = tx.send(outcome.clone());
                },
            )
            .await;
            Ok(RunnerFinished { report, env, env_id })
        },
        move |outcome| {
            Message::Runner(RunnerMsg::Finished {
                generation,
                outcome,
            })
        },
    )
}

fn finish(state: &mut AppState, outcome: Result<RunnerFinished, String>) {
    match outcome {
        Ok(finished) => {
            let RunnerFinished { report, env, env_id } = finished;
            let summary = format!(
                "Collection run finished: {} passed, {} failed, {} skipped",
                report.passed(),
                report.failed(),
                report.skipped()
            );
            if report.env_changed
                && let (Some(env), Some(id)) = (env, env_id)
            {
                let mut persist = None;
                if let Some(existing) = state.environments.iter_mut().find(|e| e.id == id) {
                    if existing != &env {
                        *existing = env.clone();
                    }
                    persist = Some(env);
                }
                if let Some(env) = persist {
                    state.write(vec![Change::PutEnvironment(env)]);
                }
            }
            let mut collection_changes = Vec::new();
            for (collection_id, writes) in &report.collection_vars_changed {
                if let Some(collection) = state
                    .collections
                    .iter_mut()
                    .find(|c| &c.id == collection_id)
                    && crate::app::scripting::apply_collection_vars(collection, writes)
                {
                    collection_changes.push(Change::SetCollectionVariables {
                        id: collection.id.clone(),
                        variables: collection.variables.clone(),
                    });
                }
            }
            if !collection_changes.is_empty() {
                state.write(collection_changes);
            }
            let outcomes: Vec<RequestOutcome> = report.outcomes().cloned().collect();
            let runner = &mut state.runner;
            runner.outcomes = outcomes;
            runner.cancelled = report.cancelled;
            runner.env_changed = report.env_changed;
            runner.report = Some(report);
            runner.phase = RunnerPhase::Done;
            runner.control = None;
            runner.receiver = None;
            if runner
                .selected_outcome
                .is_some_and(|index| index >= runner.outcomes.len())
            {
                runner.selected_outcome = None;
            }
            state.status_message = Some(summary);
        }
        Err(error) => {
            let runner = &mut state.runner;
            runner.phase = RunnerPhase::Done;
            runner.control = None;
            runner.receiver = None;
            runner.error = Some(error);
        }
    }
}

fn pick_data_file() -> Task<Message> {
    Task::perform(
        async {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("CSV or JSON data", &["csv", "json"])
                .set_title("Choose a data file")
                .pick_file()
                .await?;
            let name = file.file_name();
            let path = file.path().to_path_buf();
            let limit = crate::consts::IMPORT_FILE_LIMIT;
            let bytes = match crate::services::files::read_capped(&path, limit).await {
                Ok(bytes) => bytes,
                Err(error) => return Some(Err(error.describe(&name, limit))),
            };
            let text = String::from_utf8_lossy(&bytes);
            Some(match parse_data_file(&name, &path, &text) {
                Ok(rows) => Ok((path, rows)),
                Err(error) => Err(error),
            })
        },
        |picked| match picked {
            Some(result) => Message::Runner(RunnerMsg::DataFilePicked(Some(result))),
            None => Message::App(AppMsg::Noop),
        },
    )
}

fn save_report(state: &mut AppState, format: ReportFormat) -> Task<Message> {
    let Some(report) = state.runner.report.clone() else {
        return fail(state, "Run the collection before saving a report.");
    };
    let contents = format.render(&report);
    let file_name = format.file_name();
    let (filter, extension) = match format {
        ReportFormat::Json => ("JSON", "json"),
        ReportFormat::Junit => ("JUnit XML", "xml"),
        ReportFormat::Html => ("HTML", "html"),
    };
    state.runner.error = None;
    Task::perform(
        async move {
            let file = rfd::AsyncFileDialog::new()
                .set_title("Save collection run report")
                .set_file_name(&file_name)
                .add_filter(filter, &[extension])
                .save_file()
                .await?;
            let path: PathBuf = file.path().to_path_buf();
            let written = tokio::fs::write(&path, contents).await;
            Some(
                written
                    .map(|()| path.display().to_string())
                    .map_err(|error| format!("{}: {error}", path.display())),
            )
        },
        |outcome| match outcome {
            Some(Ok(path)) => Message::Runner(RunnerMsg::ReportSaved(Ok(path))),
            Some(Err(error)) => Message::Runner(RunnerMsg::ReportSaved(Err(error))),
            None => Message::App(AppMsg::Noop),
        },
    )
}

/// Parses a data file by extension, sniffing JSON arrays for unknown
/// extensions. A header-only CSV or empty JSON array is an error: there is
/// nothing to iterate.
pub(crate) fn parse_data_file(
    name: &str,
    path: &std::path::Path,
    text: &str,
) -> Result<Vec<DataRow>, String> {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let parsed = if extension == "json" || (extension != "csv" && text.trim_start().starts_with('[')) {
        parse_json_rows(text)
    } else {
        parse_csv(text)
    };
    match parsed {
        Ok(rows) if rows.is_empty() => Err(format!("{name} has no data rows.")),
        Ok(rows) => Ok(rows),
        Err(error) => Err(format!("{name}: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use rustman_core::domain::request::HttpMethod;
    use rustman_core::runner::{
        IterationReport, RequestOutcome, RunControl, RunReport, TestOutcome,
    };
    use rustman_core::store::{Change, WorkspaceStore as _};

    use crate::app::update::marks_session_dirty;
    use crate::app::AppState;
    use crate::domain::collection::{Collection, SavedRequest};
    use crate::domain::environment::{AppEnvironment, EnvVariable};
    use crate::message::{AppMsg, Message, RunnerMsg};
    use crate::state::runner::{ReportFormat, RunnerFinished, RunnerPhase};
    use crate::test_support::TempDir;

    use super::parse_data_file;

    fn send(state: &mut AppState, msg: RunnerMsg) -> iced::Task<Message> {
        crate::app::update::update(state, Message::Runner(msg))
    }

    fn add_collection(state: &mut AppState, name: &str) -> String {
        let collection = Collection::new(name.to_owned());
        let id = collection.id.clone();
        state.collections.push(collection);
        state.requests.insert(id.clone(), Vec::new());
        id
    }

    fn add_request(state: &mut AppState, collection_id: &str, name: &str, url: &str) -> String {
        let mut request = SavedRequest::new_in(collection_id.to_owned(), name.to_owned());
        request.url = url.to_owned();
        let id = request.id.clone();
        state
            .requests
            .entry(collection_id.to_owned())
            .or_default()
            .push(request);
        id
    }

    fn app() -> (TempDir, AppState) {
        let dir = TempDir::new("runner-update");
        let state = crate::app::boot::load(dir.path().to_path_buf());
        (dir, state)
    }

    fn outcome(iteration: usize, name: &str, status: u16) -> RequestOutcome {
        let saved = SavedRequest::new_in("c".into(), name.to_owned());
        RequestOutcome {
            iteration,
            iteration_data: Default::default(),
            request_id: saved.id.clone(),
            name: name.to_owned(),
            method: HttpMethod::Get,
            url: "https://api.test/items".into(),
            status,
            duration_ms: 5,
            size: 2,
            error: None,
            tests: vec![TestOutcome {
                name: "ok".into(),
                passed: true,
            }],
            passed: status < 400,
            skipped: false,
            skip_reason: None,
            request: rustman_core::domain::model::Request::from(saved),
            response: None,
        }
    }

    fn serve(requests: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local port");
        let addr = listener.local_addr().expect("local address");
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..requests {
                let (mut stream, _) = listener.accept().expect("a client connects");
                stream
                    .set_read_timeout(Some(Duration::from_secs(30)))
                    .expect("set a read timeout");
                let mut raw = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let read = stream.read(&mut chunk).expect("read the request");
                    if read == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..read]);
                    if raw.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let line = String::from_utf8_lossy(&raw)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_owned();
                seen.push(line);
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .expect("write the response");
                stream.flush().expect("flush the response");
            }
            seen
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn opening_picks_the_active_collections_requests_and_switching_collections_resets_them() {
        let (_dir, mut state) = app();
        let a = add_collection(&mut state, "A");
        let r1 = add_request(&mut state, &a, "One", "https://api.test/1");
        let r2 = add_request(&mut state, &a, "Two", "https://api.test/2");
        let b = add_collection(&mut state, "B");
        let rb = add_request(&mut state, &b, "Bee", "https://api.test/b");

        let _ = send(&mut state, RunnerMsg::Open);
        assert!(state.runner.open && state.modal_open());
        assert_eq!(state.runner.collection_id.as_deref(), Some(a.as_str()));
        assert!(state.runner.selected.contains(&r1) && state.runner.selected.contains(&r2));

        let _ = send(&mut state, RunnerMsg::RequestToggled(r1.clone()));
        assert!(!state.runner.selected.contains(&r1));
        assert!(state.runner.selected.contains(&r2));

        state.runner.report = Some(RunReport::default());
        state.runner.outcomes = vec![outcome(1, "Two", 200)];
        state.runner.phase = RunnerPhase::Done;
        let _ = send(&mut state, RunnerMsg::OpenCollection(b.clone()));
        assert_eq!(state.runner.collection_id.as_deref(), Some(b.as_str()));
        assert_eq!(state.runner.selected.len(), 1);
        assert!(state.runner.selected.contains(&rb));
        assert!(state.runner.report.is_none() && state.runner.outcomes.is_empty());
        assert_eq!(state.runner.phase, RunnerPhase::Idle);

        let _ = send(&mut state, RunnerMsg::CollectionChanged(a.clone()));
        assert_eq!(state.runner.selected.len(), 2);
        assert!(!state.runner.selected.contains(&rb));
        let _ = send(&mut state, RunnerMsg::CollectionChanged("missing".into()));
        assert_eq!(state.runner.collection_id.as_deref(), Some(a.as_str()));

        let _ = send(&mut state, RunnerMsg::Closed);
        assert!(!state.runner.open && !state.modal_open());
        for msg in [
            RunnerMsg::Open,
            RunnerMsg::RequestToggled(r1.clone()),
            RunnerMsg::Progress {
                generation: 0,
                outcome: Box::new(outcome(1, "One", 200)),
            },
        ] {
            let _ = send(&mut state, msg);
        }
        assert!(!marks_session_dirty(&Message::Runner(RunnerMsg::Open)));
    }

    #[test]
    fn the_environment_pick_defaults_to_the_active_one_and_keeps_an_explicit_none() {
        let (_dir, mut state) = app();
        let a = add_collection(&mut state, "A");
        add_request(&mut state, &a, "One", "https://api.test/1");
        let mut env = AppEnvironment::new("env-1".into(), "Dev".into());
        env.is_active = true;
        state.environments.push(env);

        let _ = send(&mut state, RunnerMsg::Open);
        assert_eq!(state.runner.environment_id.as_deref(), Some("env-1"));
        let _ = send(&mut state, RunnerMsg::EnvironmentChanged(None));
        assert_eq!(state.runner.environment_id, None);
        let _ = send(&mut state, RunnerMsg::Closed);
        let _ = send(&mut state, RunnerMsg::Open);
        assert_eq!(
            state.runner.environment_id, None,
            "choosing No environment survives reopening"
        );
        let _ = send(&mut state, RunnerMsg::EnvironmentChanged(Some("missing".into())));
        assert_eq!(state.runner.environment_id, None);
    }

    #[test]
    fn data_files_parse_by_extension_and_are_cleared_on_error() {
        use std::path::Path;

        let csv = parse_data_file(
            "rows.csv",
            Path::new("rows.csv"),
            "name,age\nAda,36\n\"Bo, Jr\",null\n",
        )
        .unwrap();
        assert_eq!(csv.len(), 2);
        assert_eq!(csv[0].get("name").map(String::as_str), Some("Ada"));
        assert_eq!(csv[1].get("name").map(String::as_str), Some("Bo, Jr"));

        let json = parse_data_file(
            "rows.json",
            Path::new("rows.json"),
            r#"[{"name":"Ada","n":1,"flag":true,"nothing":null}]"#,
        )
        .unwrap();
        assert_eq!(json.len(), 1);
        assert_eq!(json[0].get("n").map(String::as_str), Some("1"));
        assert_eq!(json[0].get("flag").map(String::as_str), Some("true"));
        assert_eq!(json[0].get("nothing").map(String::as_str), Some(""));

        let sniffed = parse_data_file("rows.data", Path::new("rows.data"), r#"[{"a":"b"}]"#).unwrap();
        assert_eq!(sniffed[0].get("a").map(String::as_str), Some("b"));
        let sniffed_csv = parse_data_file("rows.data", Path::new("rows.data"), "a,b\n1,2\n").unwrap();
        assert_eq!(sniffed_csv[0].get("b").map(String::as_str), Some("2"));

        assert!(parse_data_file("empty.csv", Path::new("empty.csv"), "a,b\n").unwrap_err().contains("no data rows"));
        assert!(parse_data_file("bad.json", Path::new("bad.json"), "{}").is_err());

        let (_dir, mut state) = app();
        let path = PathBuf::from("/tmp/rows.csv");
        let _ = send(
            &mut state,
            RunnerMsg::DataFilePicked(Some(Ok((path.clone(), csv.clone())))),
        );
        assert_eq!(state.runner.data_path.as_deref(), Some(path.as_path()));
        assert_eq!(state.runner.data_rows.len(), 2);
        assert!(state.runner.data_error.is_none());
        let _ = send(
            &mut state,
            RunnerMsg::DataFilePicked(Some(Err("bad.csv: boom".into()))),
        );
        assert!(state.runner.data_path.is_none());
        assert!(state.runner.data_rows.is_empty());
        assert_eq!(state.runner.data_error.as_deref(), Some("bad.csv: boom"));
        let _ = send(&mut state, RunnerMsg::DataFileCleared);
        assert!(state.runner.data_error.is_none());
        let _ = send(&mut state, RunnerMsg::DataFilePicked(None));
    }

    #[test]
    fn run_validates_selection_iterations_concurrency_data_and_tags() {
        let (_dir, mut state) = app();
        let _ = send(&mut state, RunnerMsg::Run);
        assert_eq!(state.runner.error.as_deref(), Some("Choose a collection to run."));

        let a = add_collection(&mut state, "A");
        let r1 = add_request(&mut state, &a, "One", "https://api.test/1");
        state.runner.collection_id = Some(a.clone());
        let _ = send(&mut state, RunnerMsg::Run);
        assert_eq!(
            state.runner.error.as_deref(),
            Some("Select at least one request to run.")
        );

        state.runner.selected.insert(r1.clone());
        for bad in ["0", "abc", "-1"] {
            let _ = send(&mut state, RunnerMsg::IterationsChanged(bad.into()));
            let _ = send(&mut state, RunnerMsg::Run);
            assert_eq!(
                state.runner.error.as_deref(),
                Some("Iterations must be a positive whole number.")
            );
        }
        let _ = send(&mut state, RunnerMsg::IterationsChanged(String::new()));
        let _ = send(&mut state, RunnerMsg::ParallelToggled);
        let _ = send(&mut state, RunnerMsg::ConcurrencyChanged("nope".into()));
        let _ = send(&mut state, RunnerMsg::Run);
        assert_eq!(
            state.runner.error.as_deref(),
            Some("Concurrency must be a positive whole number.")
        );
        let _ = send(&mut state, RunnerMsg::ParallelToggled);
        let _ = send(&mut state, RunnerMsg::DataFilePicked(Some(Err("x.csv: bad".into()))));
        let _ = send(&mut state, RunnerMsg::Run);
        assert_eq!(
            state.runner.error.as_deref(),
            Some("Fix the data file before running: x.csv: bad")
        );
        let _ = send(&mut state, RunnerMsg::DataFileCleared);

        let _ = send(&mut state, RunnerMsg::TagsChanged("missing".into()));
        let _ = send(&mut state, RunnerMsg::Run);
        assert_eq!(
            state.runner.error.as_deref(),
            Some("No requests match the tag filters.")
        );
        let _ = send(&mut state, RunnerMsg::TagsChanged(String::new()));
        state.requests.get_mut(&a).unwrap()[0].tags = vec!["tag".into()];
        let _ = send(&mut state, RunnerMsg::ExcludeTagsChanged("tag".into()));
        let _ = send(&mut state, RunnerMsg::Run);
        assert_eq!(
            state.runner.error.as_deref(),
            Some("No requests match the tag filters.")
        );
        assert_eq!(state.runner.phase, RunnerPhase::Idle);
    }

    #[test]
    fn a_run_streams_results_filters_tags_and_finishes_with_a_report() {
        let (base, server) = serve(2);
        let (_dir, mut state) = app();
        let a = add_collection(&mut state, "A");
        let url = format!("{base}/items?name={{{{name}}}}");
        let run_id = add_request(&mut state, &a, "List", &url);
        let skipped_id = add_request(&mut state, &a, "Skipped", &format!("{base}/skip"));
        state.requests.get_mut(&a).unwrap()[0].tags = vec!["smoke".into()];
        state.requests.get_mut(&a).unwrap()[1].tags = vec!["slow".into()];

        let _ = send(&mut state, RunnerMsg::Open);
        assert!(state.runner.selected.contains(&run_id) && state.runner.selected.contains(&skipped_id));
        let _ = send(&mut state, RunnerMsg::TagsChanged("smoke".into()));
        let _ = send(
            &mut state,
            RunnerMsg::DataFilePicked(Some(Ok((
                PathBuf::from("rows.csv"),
                vec![
                    BTreeMap::from([("name".to_owned(), "Ada".to_owned())]),
                    BTreeMap::from([("name".to_owned(), "Bo".to_owned())]),
                ],
            )))),
        );

        let task = send(&mut state, RunnerMsg::Run);
        assert_eq!(state.runner.phase, RunnerPhase::Running);
        assert_eq!(state.runner.planned_total, 2);
        assert_eq!(state.runner.generation, 1);
        crate::app::settle(&mut state, task);
        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(seen.iter().any(|line| line.contains("name=Ada")), "{seen:?}");
        assert!(seen.iter().any(|line| line.contains("name=Bo")), "{seen:?}");

        assert_eq!(state.runner.phase, RunnerPhase::Done);
        assert!(state.runner.error.is_none());
        let report = state.runner.report.as_ref().expect("a report");
        assert_eq!(report.total(), 2);
        assert_eq!(report.failed(), 0);
        assert_eq!(report.outcomes().count(), 2);
        assert_eq!(state.runner.outcomes.len(), 2);
        assert_eq!(state.runner.outcomes[0].iteration, 1);
        assert_eq!(
            state.runner.outcomes[0].iteration_data.get("name").map(String::as_str),
            Some("Ada")
        );
        assert_eq!(state.runner.outcomes[1].iteration, 2);
        assert!(state.status_message.as_deref().unwrap_or("").contains("2 passed"));
        assert!(!marks_session_dirty(&Message::Runner(RunnerMsg::Run)));

        let _ = send(&mut state, RunnerMsg::OutcomeSelected(1));
        assert_eq!(state.runner.selected_outcome, Some(1));
        let _ = send(&mut state, RunnerMsg::OutcomeSelected(9));
        assert_eq!(state.runner.selected_outcome, Some(1));
        let _ = send(&mut state, RunnerMsg::OutcomeSelected(0));
        assert_eq!(state.runner.selected_outcome, Some(0));

        let _ = send(&mut state, RunnerMsg::SaveReport(ReportFormat::Json));
        let _ = send(
            &mut state,
            RunnerMsg::ReportSaved(Ok("/tmp/report.json".into())),
        );
        assert!(state.status_message.as_deref().unwrap_or("").contains("Report saved"));
        let _ = send(&mut state, RunnerMsg::ReportSaved(Err("denied".into())));
        assert_eq!(
            state.runner.error.as_deref(),
            Some("Couldn't save the report: denied")
        );
    }

    #[test]
    fn a_run_reports_failures_and_carries_parallel_iterations_in_order() {
        let (base, server) = serve(4);
        let (_dir, mut state) = app();
        let a = add_collection(&mut state, "A");
        add_request(&mut state, &a, "List", &base);
        let _ = send(&mut state, RunnerMsg::Open);
        let _ = send(&mut state, RunnerMsg::IterationsChanged("4".into()));
        let _ = send(&mut state, RunnerMsg::ParallelToggled);
        let _ = send(&mut state, RunnerMsg::ConcurrencyChanged("2".into()));
        let task = send(&mut state, RunnerMsg::Run);
        assert_eq!(state.runner.planned_total, 4);
        crate::app::settle(&mut state, task);
        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 4);
        assert_eq!(state.runner.phase, RunnerPhase::Done);
        let iterations: Vec<_> = state.runner.outcomes.iter().map(|o| o.iteration).collect();
        assert_eq!(iterations, [1, 2, 3, 4]);
    }

    #[test]
    fn a_script_environment_change_is_applied_and_persisted_when_the_run_finishes() {
        let dir = TempDir::new("runner-env");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let env = AppEnvironment {
            id: "env-1".into(),
            name: "Dev".into(),
            variables: vec![EnvVariable::new("token".into(), "old".into())],
            is_active: true,
            color: None,
            parent_id: None,
        };
        state.environments.push(env.clone());
        state.write(vec![Change::PutEnvironment(env.clone())]);
        state.runner.open = true;
        state.runner.generation = 3;
        state.runner.phase = RunnerPhase::Running;
        state.runner.planned_total = 1;
        let mut changed = env.clone();
        changed.variables = vec![EnvVariable::new("token".into(), "new".into())];
        let report = RunReport {
            iterations: vec![IterationReport {
                iteration: 1,
                data: Default::default(),
                outcomes: vec![outcome(1, "One", 200)],
            }],
            cancelled: false,
            env_changed: true,
            collection_vars_changed: Default::default(),
            secret_values: Vec::new(),
        };
        let _ = send(
            &mut state,
            RunnerMsg::Finished {
                generation: 3,
                outcome: Ok(RunnerFinished {
                    report,
                    env: Some(changed),
                    env_id: Some(env.id.clone()),
                }),
            },
        );
        assert_eq!(state.runner.phase, RunnerPhase::Done);
        assert!(state.runner.env_changed);
        assert_eq!(
            state.environments[0].get("token"),
            Some("new"),
            "the changed environment lands in state"
        );
        let conn = state.db();
        let store = rustman_store::SqliteStore::from_connection(conn);
        let workspace = store.load_workspace().unwrap();
        assert_eq!(
            workspace.environments[0].get("token"),
            Some("new"),
            "and is written to the store"
        );
    }

    #[test]
    fn a_script_collection_variable_change_is_applied_and_persisted_when_the_run_finishes() {
        let dir = TempDir::new("runner-collection-vars");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let mut collection = Collection::new("Shop".into());
        collection.id = "col".into();
        collection.variables = vec![EnvVariable::new("tenant".into(), "old".into())];
        state.write(vec![Change::PutCollection(collection.clone())]);
        state.collections.push(collection);
        state.runner.open = true;
        state.runner.generation = 4;
        state.runner.phase = RunnerPhase::Running;
        state.runner.planned_total = 1;
        let report = RunReport {
            iterations: vec![IterationReport {
                iteration: 1,
                data: Default::default(),
                outcomes: vec![outcome(1, "One", 200)],
            }],
            cancelled: false,
            env_changed: false,
            collection_vars_changed: BTreeMap::from([(
                "col".to_owned(),
                BTreeMap::from([
                    ("tenant".to_owned(), "new".to_owned()),
                    ("fresh".to_owned(), "1".to_owned()),
                ]),
            )]),
            secret_values: Vec::new(),
        };
        let _ = send(
            &mut state,
            RunnerMsg::Finished {
                generation: 4,
                outcome: Ok(RunnerFinished {
                    report,
                    env: None,
                    env_id: None,
                }),
            },
        );
        assert_eq!(state.runner.phase, RunnerPhase::Done);
        let value = |rows: &[EnvVariable], key: &str| {
            rows.iter()
                .find(|v| v.key == key)
                .map(|v| (v.value.clone(), v.enabled))
        };
        let rows = &state.collections[0].variables;
        assert_eq!(value(rows, "tenant"), Some(("new".to_owned(), true)));
        assert_eq!(value(rows, "fresh"), Some(("1".to_owned(), true)));
        let conn = state.db();
        let store = rustman_store::SqliteStore::from_connection(conn);
        let workspace = store.load_workspace().unwrap();
        let saved = workspace
            .collections
            .iter()
            .find(|c| c.id == "col")
            .unwrap();
        assert_eq!(
            value(&saved.variables, "tenant"),
            Some(("new".to_owned(), true))
        );
        assert_eq!(value(&saved.variables, "fresh"), Some(("1".to_owned(), true)));
    }

    #[test]
    fn closing_the_window_cancels_an_active_run() {
        let (_dir, mut state) = app();
        state.runner.phase = RunnerPhase::Running;
        let control = Arc::new(RunControl::new());
        state.runner.control = Some(control.clone());
        let _ = crate::app::update::update(
            &mut state,
            Message::App(AppMsg::WindowCloseRequested(iced::window::Id::unique())),
        );
        assert!(control.is_cancelled());
        assert!(state.runner.cancelled);
        assert_eq!(state.runner.phase, RunnerPhase::Stopping);
    }

    #[test]
    fn pause_resume_stop_close_and_stale_events_are_handled() {
        let (_dir, mut state) = app();
        state.runner.open = true;
        state.runner.generation = 2;
        state.runner.phase = RunnerPhase::Running;
        state.runner.planned_total = 3;
        let control = Arc::new(RunControl::new());
        state.runner.control = Some(control.clone());

        let _ = send(
            &mut state,
            RunnerMsg::Progress {
                generation: 1,
                outcome: Box::new(outcome(1, "stale", 200)),
            },
        );
        assert!(state.runner.outcomes.is_empty());
        let _ = send(
            &mut state,
            RunnerMsg::Progress {
                generation: 2,
                outcome: Box::new(outcome(1, "One", 200)),
            },
        );
        assert_eq!(state.runner.outcomes.len(), 1);

        let _ = send(&mut state, RunnerMsg::Pause);
        assert_eq!(state.runner.phase, RunnerPhase::Paused);
        assert!(control.is_paused());
        let _ = send(&mut state, RunnerMsg::Resume);
        assert_eq!(state.runner.phase, RunnerPhase::Running);
        assert!(!control.is_paused());

        let _ = send(&mut state, RunnerMsg::Closed);
        assert_eq!(state.runner.phase, RunnerPhase::Stopping);
        assert!(state.runner.cancelled && control.is_cancelled());
        assert!(state.runner.open, "closing during a run cancels and keeps the dialog up");
        let _ = send(&mut state, RunnerMsg::Stop);
        assert_eq!(state.runner.phase, RunnerPhase::Stopping);

        let _ = send(
            &mut state,
            RunnerMsg::Progress {
                generation: 2,
                outcome: Box::new(outcome(1, "One", 200)),
            },
        );
        assert_eq!(state.runner.outcomes.len(), 2, "in-flight results still stream while stopping");

        let _ = send(
            &mut state,
            RunnerMsg::Finished {
                generation: 2,
                outcome: Ok(RunnerFinished {
                    report: RunReport {
                        iterations: vec![IterationReport {
                            iteration: 1,
                            data: Default::default(),
                            outcomes: vec![outcome(1, "One", 200)],
                        }],
                        cancelled: true,
                        env_changed: false,
                        collection_vars_changed: Default::default(),
                        secret_values: Vec::new(),
                    },
                    env: None,
                    env_id: None,
                }),
            },
        );
        assert_eq!(state.runner.phase, RunnerPhase::Done);
        assert!(state.runner.cancelled);
        assert!(state.runner.control.is_none() && state.runner.receiver.is_none());
        assert_eq!(state.runner.outcomes.len(), 1, "the report replaces streamed rows");
        let _ = send(
            &mut state,
            RunnerMsg::Progress {
                generation: 2,
                outcome: Box::new(outcome(1, "late", 200)),
            },
        );
        assert_eq!(state.runner.outcomes.len(), 1, "late progress after finish is ignored");
        let _ = send(
            &mut state,
            RunnerMsg::Finished {
                generation: 1,
                outcome: Err("stale".into()),
            },
        );
        assert!(state.runner.error.is_none());

        let _ = send(&mut state, RunnerMsg::Closed);
        assert!(!state.runner.open);

        state.runner.report = None;
        let _ = send(&mut state, RunnerMsg::SaveReport(ReportFormat::Html));
        assert_eq!(
            state.runner.error.as_deref(),
            Some("Run the collection before saving a report.")
        );
    }
}
