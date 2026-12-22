//! The shared collection runner: iterations, data-driven runs, tag filters,
//! parallel execution, run control and reports. The CLI and the app both use
//! this module so a run means the same thing in both places.
//!
//! Nothing here performs I/O or depends on a runtime: the caller reads data
//! files, provides the [`HttpTransport`], [`ScriptHost`] and [`Runner`], and
//! receives progress through a callback.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};

use futures_util::StreamExt;
use futures_util::future::Either;
use futures_util::stream::FuturesUnordered;
use futures_util::task::AtomicWaker;
use serde::Serialize;

use crate::domain::collection::{SavedRequest, merge_collection_headers};
use crate::domain::environment::AppEnvironment;
use crate::domain::group::ImportedCollection;
use crate::domain::model::{Request, Scripts, resolve_auth_settings};
use crate::domain::proxy::ResolvedProxy;
use crate::domain::request::{AuthType, HttpMethod};
use crate::domain::response::HttpResponse;
use crate::run::{Clock, CollectionScripts, HttpTransport, Run, Runner, SkipReason};
use crate::script::{FolderScripts, NextRequest, ScriptChain, ScriptHost, TestResult};
use crate::secrets::{mask_secrets, redact_url};
use crate::vars::VariableScope;

/// One row of iteration variables (a CSV record or JSON object), in column
/// order. Values are always strings: scripts and templates see them as text.
pub type DataRow = BTreeMap<String, String>;

/// Everything one collection run needs besides the transport and script host.
#[derive(Debug, Clone)]
pub struct RunPlan {
    /// The collections the selected requests belong to (one per workspace
    /// collection; a file import usually has one).
    pub collections: Vec<ImportedCollection>,
    /// The requests to run, in the order they should be sent. Requests with a
    /// collection id not in `collections` fail individually.
    pub requests: Vec<SavedRequest>,
    /// The app's global scripts (or none for a collection file).
    pub global_scripts: Scripts,
    /// Workspace-wide variables (lowest file scope).
    pub global_variables: BTreeMap<String, String>,
    /// Per-collection `.env` values, keyed by collection id, loaded at send
    /// time as the lowest-precedence named layer.
    pub dotenv: BTreeMap<String, BTreeMap<String, String>>,
    /// The workspace's environments, for the active environment's parent
    /// chain.
    pub all_environments: Vec<AppEnvironment>,
    /// Runtime overrides from `--var` (and the app's ad-hoc values). These
    /// win over iteration data.
    pub runtime: BTreeMap<String, String>,
    /// Requested iteration count. `None` means 1 without a data file, or one
    /// iteration per data row with one.
    pub iteration_count: Option<usize>,
    /// Data rows. When non-empty they drive the iterations; an explicit
    /// `iteration_count` limits or repeats them (rows cycle).
    pub data: Vec<DataRow>,
    /// Maximum iterations running at once. `1` runs sequentially, carrying
    /// environment changes from one iteration to the next. `> 1` runs each
    /// iteration against a clone of the starting environment and merges
    /// changes back in iteration order.
    pub concurrency: usize,
    /// Only run requests whose effective tags include one of these. Empty
    /// includes every request.
    pub tags: Vec<String>,
    /// Skip requests whose effective tags include any of these.
    pub exclude_tags: Vec<String>,
    /// The app-wide proxy collections inherit. A collection with `Inherit`
    /// uses this; `Custom` and `Off` override it.
    pub global_proxy: ResolvedProxy,
}

impl Default for RunPlan {
    fn default() -> Self {
        Self {
            collections: Vec::new(),
            requests: Vec::new(),
            global_scripts: Scripts::default(),
            global_variables: BTreeMap::new(),
            dotenv: BTreeMap::new(),
            all_environments: Vec::new(),
            runtime: BTreeMap::new(),
            iteration_count: None,
            data: Vec::new(),
            concurrency: 1,
            tags: Vec::new(),
            exclude_tags: Vec::new(),
            global_proxy: ResolvedProxy::System,
        }
    }
}

impl RunPlan {
    /// How many iterations the plan runs.
    pub fn iterations(&self) -> usize {
        match self.iteration_count {
            Some(count) => count.max(1),
            None if self.data.is_empty() => 1,
            None => self.data.len(),
        }
    }

    /// The data row for the 1-based `iteration`, cycling when an explicit
    /// iteration count runs past the rows.
    pub fn data_for(&self, iteration: usize) -> DataRow {
        if self.data.is_empty() {
            return DataRow::new();
        }
        let index = iteration.saturating_sub(1) % self.data.len();
        self.data[index].clone()
    }

    /// The requests that pass the tag filters, in plan order.
    pub fn selected_requests(&self) -> Vec<&SavedRequest> {
        self.requests
            .iter()
            .filter(|request| {
                request_passes_tags(
                    self.collection_for(request),
                    request,
                    &self.tags,
                    &self.exclude_tags,
                )
            })
            .collect()
    }

    fn collection_for(&self, request: &SavedRequest) -> Option<&ImportedCollection> {
        self.collections
            .iter()
            .find(|c| c.collection.id == request.collection_id)
    }

    /// Values a report must mask: every secret variable in the participating
    /// collections, environments and `.env` files.
    pub fn secret_values(&self) -> Vec<String> {
        secret_values_for(self, None)
    }
}

/// Every value a run should mask in reports and progress output: secret
/// variables from the plan's collections, environments and `.env` files, plus
/// those in the active `env`.
pub fn secret_values_for(plan: &RunPlan, env: Option<&AppEnvironment>) -> Vec<String> {
    fn push_vars(rows: &[crate::domain::environment::EnvVariable], push: &mut impl FnMut(&str)) {
        for row in rows.iter().filter(|v| v.secret) {
            push(&row.value);
        }
    }
    fn walk_group(group: &crate::domain::group::ImportedGroup, push: &mut impl FnMut(&str)) {
        push_vars(&group.variables, push);
        for request in &group.requests {
            push_vars(&request.request_vars, push);
        }
        for child in &group.groups {
            walk_group(child, push);
        }
    }
    let mut values = Vec::new();
    let mut push = |value: &str| {
        if !value.trim().is_empty() {
            values.push(value.to_owned());
        }
    };
    for map in plan.dotenv.values() {
        for value in map.values() {
            push(value);
        }
    }
    for collection in &plan.collections {
        push_vars(&collection.collection.variables, &mut push);
        if let Some(settings) = &collection.collection.settings {
            push_vars(&settings.response_vars, &mut push);
        }
        for group in &collection.groups {
            walk_group(group, &mut push);
        }
        for request in &collection.requests {
            push_vars(&request.request_vars, &mut push);
        }
    }
    for request in &plan.requests {
        push_vars(&request.request_vars, &mut push);
    }
    for environment in &plan.all_environments {
        push_vars(&environment.variables, &mut push);
    }
    if let Some(env) = env {
        push_vars(&env.variables, &mut push);
    }
    values.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    values.dedup();
    values
}

/// Pause/resume/cancel control for a run. The app toggles it from its message
/// loop; the CLI leaves the no-op default.
#[derive(Debug, Default)]
pub struct RunControl {
    paused: AtomicBool,
    cancelled: AtomicBool,
    waker: AtomicWaker,
}

impl RunControl {
    /// A running, unpaused control.
    pub fn new() -> Self {
        Self::default()
    }

    /// Stops before starting further requests; in-flight requests finish.
    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }

    /// Continues after [`RunControl::pause`].
    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
        self.waker.wake();
    }

    /// Stops the run, dropping in-flight request futures.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.waker.wake();
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Resolves once the control is neither paused nor cancelled.
    pub async fn wait_until_runnable(&self) {
        WaitUntilRunnable { control: self }.await;
    }

    /// Resolves when [`RunControl::cancel`] is called.
    pub fn cancelled(&self) -> Cancelled<'_> {
        Cancelled { control: self }
    }
}

struct WaitUntilRunnable<'a> {
    control: &'a RunControl,
}

impl Future for WaitUntilRunnable<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if !self.control.is_paused() || self.control.is_cancelled() {
            return Poll::Ready(());
        }
        self.control.waker.register(cx.waker());
        if !self.control.is_paused() || self.control.is_cancelled() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

/// Future returned by [`RunControl::cancelled`].
pub struct Cancelled<'a> {
    control: &'a RunControl,
}

impl Future for Cancelled<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.control.is_cancelled() {
            return Poll::Ready(());
        }
        self.control.waker.register(cx.waker());
        if self.control.is_cancelled() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

/// How one request went. This is both the report row and the app's detail
/// item (the latter keeps the sent request and response).
#[derive(Debug, Clone)]
pub struct RequestOutcome {
    /// 1-based iteration number.
    pub iteration: usize,
    /// The data row in effect for this iteration (empty without a data file).
    pub iteration_data: DataRow,
    pub request_id: String,
    pub name: String,
    pub method: HttpMethod,
    /// The URL as sent, with credentials masked by [`redact_url`].
    pub url: String,
    /// `0` when no response came back.
    pub status: u16,
    pub duration_ms: u64,
    pub size: usize,
    /// Why nothing came back, or why a script didn't run to the end.
    pub error: Option<String>,
    pub tests: Vec<TestOutcome>,
    pub passed: bool,
    /// The request was not sent: collection runs skip SSE requests and
    /// requests whose pre-request script called `skip_request()`.
    pub skipped: bool,
    /// Why the request was skipped, when it was.
    pub skip_reason: Option<SkipReason>,
    /// The request after its pre-request scripts, for the app's detail view.
    pub request: Request,
    /// The raw response, for the app's detail view; `None` when nothing came
    /// back (or the request was skipped).
    pub response: Option<HttpResponse>,
}

/// One test assertion's final result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestOutcome {
    pub name: String,
    pub passed: bool,
}

impl RequestOutcome {
    /// A request fails when nothing came back, a script failed, its status
    /// is 400 or more, or one of its tests failed. Skipped requests pass.
    pub fn from_run(iteration: usize, iteration_data: DataRow, run: Run) -> Self {
        let Run {
            request,
            url,
            pre_request,
            response,
            tests,
            skipped: skip_reason,
        } = run;
        let skipped = skip_reason.is_some();
        let error = response
            .as_ref()
            .and_then(|r| r.error.clone())
            .or(pre_request.error)
            .or(tests.error);
        let status = response.as_ref().map_or(0, |r| r.status);
        let duration_ms = response.as_ref().map_or(0, |r| r.duration_ms);
        let size = response.as_ref().map_or(0, |r| r.body_size);
        let test_outcomes: Vec<TestOutcome> = tests
            .tests
            .into_iter()
            .map(|TestResult { name, passed }| TestOutcome { name, passed })
            .collect();
        let passed =
            skipped || (error.is_none() && status < 400 && test_outcomes.iter().all(|t| t.passed));
        Self {
            iteration,
            iteration_data,
            request_id: request.id.as_str().to_owned(),
            name: request.name.clone(),
            method: request.method.clone(),
            url: redact_url(&url),
            status,
            duration_ms,
            size,
            error,
            tests: test_outcomes,
            passed,
            skipped,
            skip_reason,
            request,
            response,
        }
    }
}

/// One iteration's results, in request order.
#[derive(Debug, Clone)]
pub struct IterationReport {
    /// 1-based iteration number.
    pub iteration: usize,
    /// The data row used, or empty without a data file.
    pub data: DataRow,
    pub outcomes: Vec<RequestOutcome>,
}

/// The whole run's results, in deterministic iteration-then-request order
/// even when iterations ran in parallel.
#[derive(Debug, Clone, Default)]
pub struct RunReport {
    pub iterations: Vec<IterationReport>,
    /// The run was stopped with [`RunControl::cancel`]; results are partial.
    pub cancelled: bool,
    /// A script changed the environment during the run.
    pub env_changed: bool,
    /// Collection variable writes made by scripts, keyed by collection id
    /// and then variable name, in the order later writes won.
    pub collection_vars_changed: BTreeMap<String, BTreeMap<String, String>>,
    /// Values masked as `****` in every report for this run.
    pub secret_values: Vec<String>,
}

impl RunReport {
    /// Every request outcome, iteration-major and in request order.
    pub fn outcomes(&self) -> impl Iterator<Item = &RequestOutcome> {
        self.iterations.iter().flat_map(|i| i.outcomes.iter())
    }

    pub fn total(&self) -> usize {
        self.outcomes().count()
    }

    pub fn failed(&self) -> usize {
        self.outcomes().filter(|o| !o.passed).count()
    }

    pub fn skipped(&self) -> usize {
        self.outcomes().filter(|o| o.skipped).count()
    }

    pub fn passed(&self) -> usize {
        self.outcomes().filter(|o| o.passed).count()
    }
}

/// Runs `plan` with `runner` and `host`, reporting each completed request to
/// `progress`. `env` is updated by scripts; when present, parallel runs merge
/// each iteration's changes back in iteration order.
pub async fn run_collection<T, C, H, P>(
    runner: &Runner<T, C>,
    host: &H,
    plan: &RunPlan,
    mut env: Option<&mut AppEnvironment>,
    control: &RunControl,
    mut progress: P,
) -> RunReport
where
    T: HttpTransport,
    C: Clock,
    H: ScriptHost,
    P: FnMut(&RequestOutcome),
{
    let requests = plan.selected_requests();
    let iterations = plan.iterations();
    let concurrency = plan.concurrency.max(1);
    let mut report = RunReport {
        cancelled: control.is_cancelled(),
        secret_values: secret_values_for(plan, env.as_deref()),
        ..RunReport::default()
    };
    if requests.is_empty() || iterations == 0 {
        return report;
    }
    if concurrency <= 1 || iterations == 1 {
        run_sequential(
            runner,
            host,
            plan,
            &requests,
            iterations,
            env.as_deref_mut(),
            control,
            &mut progress,
            &mut report,
        )
        .await;
    } else {
        run_parallel(
            runner,
            host,
            plan,
            &requests,
            iterations,
            concurrency,
            env.as_deref_mut(),
            control,
            &mut progress,
            &mut report,
        )
        .await;
    }
    if let Some(env) = env.as_deref() {
        let before = report.secret_values.len();
        for row in env.variables.iter().filter(|v| v.secret) {
            if !row.value.trim().is_empty() {
                report.secret_values.push(row.value.clone());
            }
        }
        if report.secret_values.len() != before {
            report
                .secret_values
                .sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
            report.secret_values.dedup();
        }
    }
    report.cancelled |= control.is_cancelled();
    report
}

/// The result of running one request, with the changes and runner control
/// the loop needs after it.
struct RunRequestResult {
    outcome: RequestOutcome,
    env_changed: bool,
    runtime_writes: BTreeMap<String, String>,
    collection_writes: BTreeMap<String, BTreeMap<String, String>>,
    next_request: Option<NextRequest>,
    stop_execution: bool,
}

impl RunRequestResult {
    fn new(outcome: RequestOutcome) -> Self {
        Self {
            outcome,
            env_changed: false,
            runtime_writes: BTreeMap::new(),
            collection_writes: BTreeMap::new(),
            next_request: None,
            stop_execution: false,
        }
    }
}

fn merge_collection_writes(
    into: &mut BTreeMap<String, BTreeMap<String, String>>,
    collection_id: &str,
    writes: &BTreeMap<String, String>,
) {
    if writes.is_empty() {
        return;
    }
    let target = into.entry(collection_id.to_owned()).or_default();
    for (key, value) in writes {
        target.insert(key.clone(), value.clone());
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_sequential<T, C, H, P>(
    runner: &Runner<T, C>,
    host: &H,
    plan: &RunPlan,
    requests: &[&SavedRequest],
    iterations: usize,
    mut env: Option<&mut AppEnvironment>,
    control: &RunControl,
    progress: &mut P,
    report: &mut RunReport,
) where
    T: HttpTransport,
    C: Clock,
    H: ScriptHost,
    P: FnMut(&RequestOutcome),
{
    let mut runtime_writes: BTreeMap<String, String> = BTreeMap::new();
    let mut collection_writes: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut stop_run = false;
    for iteration in 1..=iterations {
        if control.is_cancelled() || stop_run {
            break;
        }
        let data = plan.data_for(iteration);
        let mut runtime = iteration_runtime(&data, &plan.runtime);
        for (key, value) in &runtime_writes {
            runtime.insert(key.clone(), value.clone());
        }
        let mut outcomes = Vec::with_capacity(requests.len());
        let mut index = 0usize;
        while index < requests.len() {
            control.wait_until_runnable().await;
            if control.is_cancelled() {
                break;
            }
            let saved = requests[index];
            let completed = {
                let work = run_request(
                    runner,
                    host,
                    plan,
                    saved,
                    iteration,
                    &data,
                    &runtime,
                    &collection_writes,
                    env.as_deref_mut(),
                );
                futures_util::pin_mut!(work);
                let cancelled = control.cancelled();
                futures_util::pin_mut!(cancelled);
                match futures_util::future::select(work, cancelled).await {
                    Either::Left((result, _)) => Some(result),
                    Either::Right(((), _)) => None,
                }
            };
            let Some(result) = completed else {
                break;
            };
            report.env_changed |= result.env_changed;
            for (key, value) in result.runtime_writes {
                runtime.insert(key.clone(), value.clone());
                runtime_writes.insert(key, value);
            }
            for (collection_id, writes) in result.collection_writes {
                merge_collection_writes(&mut collection_writes, &collection_id, &writes);
                merge_collection_writes(
                    &mut report.collection_vars_changed,
                    &collection_id,
                    &writes,
                );
            }
            progress(&result.outcome);
            outcomes.push(result.outcome);
            if result.stop_execution {
                stop_run = true;
                break;
            }
            match result.next_request {
                Some(NextRequest::Stop) => {
                    stop_run = true;
                    break;
                }
                Some(NextRequest::Name(name)) => {
                    match requests.iter().position(|request| request.name == name) {
                        Some(next) => index = next,
                        None => {
                            stop_run = true;
                            break;
                        }
                    }
                }
                None => index += 1,
            }
        }
        if outcomes.is_empty() {
            break;
        }
        report.iterations.push(IterationReport {
            iteration,
            data,
            outcomes,
        });
        if stop_run {
            break;
        }
    }
}

struct ParallelIteration {
    data: DataRow,
    runtime: BTreeMap<String, String>,
    collection_writes: BTreeMap<String, BTreeMap<String, String>>,
    next_request: usize,
    env: Option<AppEnvironment>,
    outcomes: Vec<RequestOutcome>,
    started: bool,
    finished: bool,
    pending: bool,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn run_parallel<T, C, H, P>(
    runner: &Runner<T, C>,
    host: &H,
    plan: &RunPlan,
    requests: &[&SavedRequest],
    iterations: usize,
    concurrency: usize,
    env: Option<&mut AppEnvironment>,
    control: &RunControl,
    progress: &mut P,
    report: &mut RunReport,
) where
    T: HttpTransport,
    C: Clock,
    H: ScriptHost,
    P: FnMut(&RequestOutcome),
{
    let base_env = env.as_ref().map(|e| (*e).clone());
    let mut states: Vec<ParallelIteration> = (1..=iterations)
        .map(|iteration| {
            let data = plan.data_for(iteration);
            let runtime = iteration_runtime(&data, &plan.runtime);
            ParallelIteration {
                data,
                runtime,
                collection_writes: BTreeMap::new(),
                next_request: 0,
                env: base_env.clone(),
                outcomes: Vec::new(),
                started: false,
                finished: false,
                pending: false,
            }
        })
        .collect();

    let mut pending = FuturesUnordered::new();
    let mut next_to_start = 0usize;
    let mut stop_run = false;

    loop {
        if control.is_cancelled() {
            break;
        }
        if stop_run {
            for state in &mut states {
                if !state.pending {
                    state.finished = true;
                }
            }
        } else if control.is_paused() {
            if pending.is_empty() {
                control.wait_until_runnable().await;
                continue;
            }
            // Let in-flight requests finish while paused; start nothing new.
        } else {
            // Continue started iterations that finished a request and have
            // more, keeping their slots, then start new iterations in order.
            for (index, state) in states.iter_mut().enumerate() {
                if !state.started || state.finished || state.pending {
                    continue;
                }
                let Some(saved) = requests.get(state.next_request).copied() else {
                    state.finished = true;
                    continue;
                };
                state.pending = true;
                state.next_request += 1;
                let iteration = index + 1;
                let runtime = state.runtime.clone();
                let collection_writes = state.collection_writes.clone();
                let data = state.data.clone();
                let env = state.env.take();
                let future = run_parallel_one(
                    runner,
                    host,
                    plan,
                    saved,
                    iteration,
                    data,
                    runtime,
                    collection_writes,
                    env,
                );
                pending.push(future);
            }
            let mut slots = states.iter().filter(|s| s.started && !s.finished).count();
            while slots < concurrency && next_to_start < iterations {
                let index = next_to_start;
                next_to_start += 1;
                let Some(saved) = requests.first().copied() else {
                    states[index].finished = true;
                    continue;
                };
                let state = &mut states[index];
                state.started = true;
                state.pending = true;
                state.next_request = 1;
                let iteration = index + 1;
                let runtime = state.runtime.clone();
                let collection_writes = state.collection_writes.clone();
                let data = state.data.clone();
                let env = state.env.take();
                let future = run_parallel_one(
                    runner,
                    host,
                    plan,
                    saved,
                    iteration,
                    data,
                    runtime,
                    collection_writes,
                    env,
                );
                pending.push(future);
                slots += 1;
            }
        }
        if pending.is_empty() {
            if states.iter().all(|s| s.finished) || next_to_start >= iterations {
                break;
            }
            if control.is_paused() {
                control.wait_until_runnable().await;
                continue;
            }
            continue;
        }
        let completed = {
            let next = pending.next();
            futures_util::pin_mut!(next);
            let cancelled = control.cancelled();
            futures_util::pin_mut!(cancelled);
            match futures_util::future::select(next, cancelled).await {
                Either::Left((result, _)) => result,
                Either::Right(((), _)) => None,
            }
        };
        let Some((index, new_env, result)) = completed else {
            break;
        };
        report.env_changed |= result.env_changed;
        progress(&result.outcome);
        let state = &mut states[index];
        state.pending = false;
        state.env = new_env;
        for (key, value) in result.runtime_writes {
            state.runtime.insert(key, value);
        }
        for (collection_id, writes) in result.collection_writes {
            merge_collection_writes(&mut state.collection_writes, &collection_id, &writes);
        }
        if result.stop_execution {
            stop_run = true;
        }
        state.outcomes.push(result.outcome);
        if result.stop_execution {
            state.finished = true;
        } else {
            match result.next_request {
                Some(NextRequest::Stop) => state.finished = true,
                Some(NextRequest::Name(name)) => {
                    match requests.iter().position(|request| request.name == name) {
                        Some(next) => state.next_request = next,
                        None => state.finished = true,
                    }
                }
                None => {
                    if state.next_request >= requests.len() {
                        state.finished = true;
                    }
                }
            }
        }
    }

    // Merge each iteration's environment and collection-variable changes
    // back in iteration order.
    for state in &states {
        for (collection_id, writes) in &state.collection_writes {
            merge_collection_writes(&mut report.collection_vars_changed, collection_id, writes);
        }
    }
    if let Some(env) = env {
        for state in &states {
            let Some(changed) = &state.env else { continue };
            let Some(initial) = &base_env else { continue };
            for (key, value) in changed.pairs() {
                if initial.get(key) != Some(value) {
                    env.set(key, value.to_owned());
                    report.env_changed = true;
                }
            }
        }
    }

    for (index, state) in states.into_iter().enumerate() {
        if state.started && !state.outcomes.is_empty() {
            report.iterations.push(IterationReport {
                iteration: index + 1,
                data: state.data,
                outcomes: state.outcomes,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_parallel_one<T, C, H>(
    runner: &Runner<T, C>,
    host: &H,
    plan: &RunPlan,
    saved: &SavedRequest,
    iteration: usize,
    data: DataRow,
    runtime: BTreeMap<String, String>,
    collection_writes: BTreeMap<String, BTreeMap<String, String>>,
    mut env: Option<AppEnvironment>,
) -> (usize, Option<AppEnvironment>, RunRequestResult)
where
    T: HttpTransport,
    C: Clock,
    H: ScriptHost,
{
    let result = run_request(
        runner,
        host,
        plan,
        saved,
        iteration,
        &data,
        &runtime,
        &collection_writes,
        env.as_mut(),
    )
    .await;
    (iteration - 1, env, result)
}

fn iteration_runtime(
    data: &DataRow,
    overrides: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut runtime = data.clone();
    for (key, value) in overrides {
        runtime.insert(key.clone(), value.clone());
    }
    runtime
}

/// Runs one saved request against the collection it belongs to.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn run_request<T, C, H>(
    runner: &Runner<T, C>,
    host: &H,
    plan: &RunPlan,
    saved: &SavedRequest,
    iteration: usize,
    data: &DataRow,
    runtime: &BTreeMap<String, String>,
    collection_writes: &BTreeMap<String, BTreeMap<String, String>>,
    env: Option<&mut AppEnvironment>,
) -> RunRequestResult
where
    T: HttpTransport,
    C: Clock,
    H: ScriptHost,
{
    let Some(collection) = plan.collection_for(saved) else {
        let request = Request::from(saved.clone());
        let outcome = RequestOutcome {
            iteration,
            iteration_data: data.clone(),
            request_id: saved.id.clone(),
            name: saved.name.clone(),
            method: saved.method.clone(),
            url: redact_url(&request.url),
            status: 0,
            duration_ms: 0,
            size: 0,
            error: Some(format!(
                "collection '{}' is not part of this run",
                saved.collection_id
            )),
            tests: Vec::new(),
            passed: false,
            skipped: false,
            skip_reason: None,
            request,
            response: None,
        };
        return RunRequestResult::new(outcome);
    };
    let request = prepare_collection_request(collection, saved);
    let empty_dotenv = BTreeMap::new();
    let dotenv = plan
        .dotenv
        .get(&collection.collection.id)
        .unwrap_or(&empty_dotenv);
    let mut scope = VariableScope::for_request_with_dotenv(
        collection,
        saved,
        env.as_deref(),
        &plan.all_environments,
        &plan.global_variables,
        dotenv,
        runtime,
    );
    if let Some(writes) = collection_writes.get(&collection.collection.id) {
        for (name, value) in writes {
            scope.set_collection_var(name, value);
        }
    }
    scope.set_oauth2_tokens(saved_oauth2_tokens(&plan.collections));
    scope.set_oauth2_tokens(runner.oauth2_tokens());
    let settings = collection.collection.settings_or_default();
    let resolved_proxy = settings.proxy.resolve(&plan.global_proxy);
    let chain_folders = folder_chain(collection, saved.group_id.as_deref());
    let folders: Vec<FolderScripts<'_>> = chain_folders
        .iter()
        .rev()
        .map(|group| FolderScripts {
            pre_request: &group.scripts.pre_request,
            post_response: &group.scripts.post_response,
            tests: &group.scripts.test,
        })
        .collect();
    let iteration_data: Vec<(String, String)> = data
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let chain = ScriptChain {
        flow: settings.script_flow,
        collection_pre_request: &settings.scripts.pre_request,
        collection_post_response: &settings.scripts.post_response,
        collection_tests: &settings.tests,
        folders: &folders,
        iteration_data: &iteration_data,
    };
    let run = runner
        .run_with_collection_in(
            host,
            &plan.global_scripts,
            CollectionScripts {
                chain,
                proxy: Some(&resolved_proxy),
                accept_invalid_certs: settings.accept_invalid_certs,
            },
            request,
            &scope,
            env,
        )
        .await;
    let env_changed = run.pre_request.env_changed || run.tests.env_changed;
    let mut runtime_writes = run.pre_request.runtime_vars.clone();
    runtime_writes.extend(run.tests.runtime_vars.clone());
    let mut writes = run.pre_request.collection_vars.clone();
    writes.extend(run.tests.collection_vars.clone());
    let mut collection_writes_by_id = BTreeMap::new();
    if !writes.is_empty() {
        collection_writes_by_id.insert(collection.collection.id.clone(), writes);
    }
    let next_request = run
        .tests
        .next_request
        .clone()
        .or_else(|| run.pre_request.next_request.clone());
    let stop_execution = run.pre_request.stop_execution || run.tests.stop_execution;
    let outcome = RequestOutcome::from_run(iteration, data.clone(), run);
    RunRequestResult {
        outcome,
        env_changed,
        runtime_writes,
        collection_writes: collection_writes_by_id,
        next_request,
        stop_execution,
    }
}

/// OAuth 2.0 access tokens saved on auth configs in `collections`, keyed by
/// `token_id`, for `{{$oauth2.<id>.access_token}}`.
fn saved_oauth2_tokens(collections: &[ImportedCollection]) -> BTreeMap<String, String> {
    fn add(out: &mut BTreeMap<String, String>, id: &str, token: &str) {
        let (id, token) = (id.trim(), token.trim());
        if !id.is_empty() && !token.is_empty() {
            out.insert(id.to_owned(), token.to_owned());
        }
    }
    let mut out = BTreeMap::new();
    for collection in collections {
        if let Some(settings) = &collection.collection.settings
            && settings.auth.auth_type == AuthType::OAuth2
        {
            add(
                &mut out,
                &settings.auth.oauth2_token_id,
                &settings.auth.oauth2_access_token,
            );
        }
        for group in collection.all_groups() {
            if let Some(auth) = &group.auth
                && auth.auth_type == AuthType::OAuth2
            {
                add(&mut out, &auth.oauth2_token_id, &auth.oauth2_access_token);
            }
        }
        for request in collection.all_requests() {
            if request.auth_type == AuthType::OAuth2 {
                add(
                    &mut out,
                    &request.oauth2_token_id,
                    &request.oauth2_access_token,
                );
            }
        }
    }
    out
}

/// The request a saved request sends as inside `collection`: its headers gain
/// the collection's enabled headers (its own win) and its auth is resolved
/// through the folder chain to the collection.
pub fn prepare_collection_request(
    collection: &ImportedCollection,
    saved: &SavedRequest,
) -> Request {
    let mut request = Request::from(saved.clone());
    let settings = collection.collection.settings_or_default();
    merge_collection_headers(&mut request.headers, &settings.headers);
    let chain = collection.folder_auth_chain(saved);
    let folder_refs: Vec<_> = chain.iter().collect();
    let collection_auth = settings.auth.to_auth_settings();
    request.auth = resolve_auth_settings(&request.auth, &folder_refs, Some(&collection_auth));
    request
}

/// The tags that apply to `request` in `collection`: collection tags, then
/// folders from outermost to innermost, then the request's own. Blank tags
/// are dropped and duplicates collapse, keeping first-seen order.
pub fn effective_tags(collection: &ImportedCollection, request: &SavedRequest) -> Vec<String> {
    let mut tags = Vec::new();
    extend_tags(&mut tags, &collection.collection.tags);
    let folders = folder_chain(collection, request.group_id.as_deref());
    for folder in folders.iter().rev() {
        extend_tags(&mut tags, &folder.tags);
    }
    extend_tags(&mut tags, &request.tags);
    let mut seen = HashSet::new();
    tags.retain(|tag| seen.insert(tag.clone()));
    tags
}

fn extend_tags(out: &mut Vec<String>, tags: &[String]) {
    for tag in tags {
        let tag = tag.trim();
        if !tag.is_empty() {
            out.push(tag.to_owned());
        }
    }
}

fn folder_chain<'a>(
    collection: &'a ImportedCollection,
    group_id: Option<&str>,
) -> Vec<&'a crate::domain::group::ImportedGroup> {
    let groups = collection.all_groups();
    let mut chain = Vec::new();
    let mut current = group_id.map(str::to_owned);
    let mut seen = HashSet::new();
    while let Some(id) = current {
        if !seen.insert(id.clone()) {
            break;
        }
        let Some(group) = groups.iter().find(|g| g.id == id) else {
            break;
        };
        chain.push(*group);
        current = (!group.parent_is_collection).then(|| group.parent_id.clone());
    }
    chain
}

/// Parses a comma-separated tag list, trimming blanks.
pub fn parse_tag_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect()
}

fn request_passes_tags(
    collection: Option<&ImportedCollection>,
    request: &SavedRequest,
    include: &[String],
    exclude: &[String],
) -> bool {
    let tags = match collection {
        Some(collection) => effective_tags(collection, request),
        None => {
            let mut tags = Vec::new();
            extend_tags(&mut tags, &request.tags);
            tags
        }
    };
    let has_any = |wanted: &[String]| {
        wanted
            .iter()
            .any(|w| tags.iter().any(|tag| tag.eq_ignore_ascii_case(w.trim())))
    };
    (include.is_empty() || has_any(include)) && !has_any(exclude)
}

/// Parses a CSV file's text into rows keyed by header names.
///
/// Handles a UTF-8 BOM, CRLF or LF line endings, quoted fields with commas,
/// doubled quotes and line breaks, skips blank lines, pads short rows with
/// empty values and rejects rows with extra fields or an unterminated quote.
pub fn parse_csv(text: &str) -> Result<Vec<DataRow>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let records = csv_records(text)?;
    let mut records = records.into_iter();
    let Some(header) = records.next() else {
        return Ok(Vec::new());
    };
    let headers: Vec<String> = header.into_iter().map(|h| h.trim().to_owned()).collect();
    if headers.iter().all(String::is_empty) {
        return Ok(Vec::new());
    }
    if let Some(index) = headers.iter().position(String::is_empty) {
        return Err(format!("CSV column {} has no name", index + 1));
    }
    let mut seen = HashSet::new();
    for name in &headers {
        if !seen.insert(name.clone()) {
            return Err(format!("CSV column '{name}' appears more than once"));
        }
    }
    let mut rows = Vec::new();
    for (line, fields) in records.enumerate() {
        let record = line + 2;
        if fields.iter().all(String::is_empty) {
            continue;
        }
        if fields.len() > headers.len() {
            return Err(format!(
                "CSV row {record} has {} fields but the header has {}",
                fields.len(),
                headers.len()
            ));
        }
        let mut row = DataRow::new();
        for (index, header) in headers.iter().enumerate() {
            row.insert(
                header.clone(),
                fields.get(index).cloned().unwrap_or_default(),
            );
        }
        rows.push(row);
    }
    Ok(rows)
}

/// Splits CSV text into records. An empty input yields no records; a final
/// newline does not add a blank record; blank lines yield empty records which
/// callers skip.
fn csv_records(text: &str) -> Result<Vec<Vec<String>>, String> {
    let mut records = Vec::new();
    let mut record = Vec::new();
    let mut field = String::new();
    let mut chars = text.chars().peekable();
    let mut in_quotes = false;
    let mut field_started = false;
    let mut quote_line = 1usize;
    let mut line = 1usize;
    let mut record_has_content = false;

    while let Some(ch) = chars.next() {
        if in_quotes {
            match ch {
                '"' => {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        field.push('"');
                    } else {
                        in_quotes = false;
                    }
                }
                '\n' => {
                    line += 1;
                    field.push('\n');
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    line += 1;
                    field.push('\n');
                }
                other => field.push(other),
            }
            continue;
        }
        match ch {
            '"' if field.is_empty() && !field_started => {
                in_quotes = true;
                field_started = true;
                quote_line = line;
            }
            '"' => {
                // A quote inside an unquoted field is kept literally; only a
                // field that starts with one is quoted.
                field.push('"');
                field_started = true;
            }
            ',' => {
                record.push(std::mem::take(&mut field));
                field_started = false;
                record_has_content = true;
            }
            '\n' | '\r' => {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                if record_has_content || !field.is_empty() || field_started {
                    record.push(std::mem::take(&mut field));
                    records.push(std::mem::take(&mut record));
                }
                field.clear();
                field_started = false;
                record_has_content = false;
                line += 1;
            }
            other => {
                field.push(other);
                field_started = true;
            }
        }
    }
    if in_quotes {
        return Err(format!(
            "unterminated quoted field starting on line {quote_line}"
        ));
    }
    if record_has_content || !field.is_empty() || field_started || !record.is_empty() {
        record.push(field);
        records.push(record);
    }
    Ok(records)
}

/// Parses a JSON array of objects into rows. Scalars become their text;
/// `null` becomes the empty string; nested arrays and objects keep their JSON
/// text.
pub fn parse_json_rows(text: &str) -> Result<Vec<DataRow>, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("invalid JSON data: {e}"))?;
    let serde_json::Value::Array(items) = value else {
        return Err("JSON data must be an array of objects".to_owned());
    };
    let mut rows = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        let serde_json::Value::Object(map) = item else {
            return Err(format!("JSON data item {} is not an object", index + 1));
        };
        let mut row = DataRow::new();
        for (key, value) in map {
            let text = match value {
                serde_json::Value::Null => String::new(),
                serde_json::Value::String(s) => s,
                serde_json::Value::Bool(b) => b.to_string(),
                serde_json::Value::Number(n) => n.to_string(),
                other => serde_json::to_string(&other).unwrap_or_default(),
            };
            row.insert(key, text);
        }
        rows.push(row);
    }
    Ok(rows)
}

// ── Reports ───────────────────────────────────────────────────────────────────

#[derive(Serialize)]
struct JsonReport<'a> {
    requests: Vec<JsonOutcome<'a>>,
    total: usize,
    failed: usize,
    skipped: usize,
    iterations: Vec<JsonIteration<'a>>,
}

#[derive(Serialize)]
struct JsonIteration<'a> {
    iteration: usize,
    data: &'a DataRow,
    total: usize,
    failed: usize,
    skipped: usize,
}

#[derive(Serialize)]
struct JsonOutcome<'a> {
    name: &'a str,
    method: &'static str,
    url: &'a str,
    status: u16,
    duration_ms: u64,
    size: usize,
    error: &'a Option<String>,
    tests: &'a [TestOutcome],
    passed: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    skipped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    skip_reason: Option<&'static str>,
    iteration: usize,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    iteration_data: &'a DataRow,
}

impl RequestOutcome {
    fn json(&self) -> JsonOutcome<'_> {
        JsonOutcome {
            name: &self.name,
            method: self.method.as_str(),
            url: &self.url,
            status: self.status,
            duration_ms: self.duration_ms,
            size: self.size,
            error: &self.error,
            tests: &self.tests,
            passed: self.passed,
            skipped: self.skipped,
            skip_reason: self.skip_reason.map(SkipReason::label),
            iteration: self.iteration,
            iteration_data: &self.iteration_data,
        }
    }
}

/// The JSON report: the CLI's established `requests`/`total`/`failed`/
/// `skipped` shape extended with each request's `iteration` (and
/// `iteration_data` when a data file was used) and an `iterations` summary.
pub fn report_json(report: &RunReport) -> String {
    let json = JsonReport {
        requests: report.outcomes().map(RequestOutcome::json).collect(),
        total: report.total(),
        failed: report.failed(),
        skipped: report.skipped(),
        iterations: report
            .iterations
            .iter()
            .map(|iteration| JsonIteration {
                iteration: iteration.iteration,
                data: &iteration.data,
                total: iteration.outcomes.len(),
                failed: iteration.outcomes.iter().filter(|o| !o.passed).count(),
                skipped: iteration.outcomes.iter().filter(|o| o.skipped).count(),
            })
            .collect(),
    };
    let mut value = serde_json::to_value(&json).unwrap_or(serde_json::Value::Null);
    mask_json(&mut value, &report.secret_values);
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_owned())
}

fn mask_json(value: &mut serde_json::Value, secrets: &[String]) {
    match value {
        serde_json::Value::String(text) => *text = mask_secrets(text, secrets),
        serde_json::Value::Array(items) => {
            for item in items {
                mask_json(item, secrets);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values_mut() {
                mask_json(item, secrets);
            }
        }
        _ => {}
    }
}

/// A `JUnit` XML report with one testcase per request outcome and iteration in
/// the classname.
pub fn report_junit(report: &RunReport) -> String {
    let total_time: f64 = report
        .outcomes()
        .map(|o| o.duration_ms as f64 / 1000.0)
        .sum();
    let mut xml = String::new();
    let _ = writeln!(xml, r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    let _ = writeln!(
        xml,
        r#"<testsuites name="Rustman" tests="{}" failures="{}" skipped="{}" time="{total_time:.3}">"#,
        report.total(),
        report.failed(),
        report.skipped()
    );
    let _ = writeln!(
        xml,
        r#"  <testsuite name="Collection run" tests="{}" failures="{}" skipped="{}" time="{total_time:.3}">"#,
        report.total(),
        report.failed(),
        report.skipped()
    );
    for outcome in report.outcomes() {
        let classname = format!("Iteration {}", outcome.iteration);
        let name = xml_escape(&mask_secrets(&outcome.name, &report.secret_values));
        let time = outcome.duration_ms as f64 / 1000.0;
        if outcome.skipped {
            let _ = writeln!(
                xml,
                r#"    <testcase classname="{classname}" name="{name}" time="{time:.3}">"#
            );
            let label = outcome.skip_reason.map_or("SSE", SkipReason::label);
            let _ = writeln!(xml, r#"      <skipped message="skipped ({label})"/>"#);
            let _ = writeln!(xml, "    </testcase>");
        } else if outcome.passed {
            let _ = writeln!(
                xml,
                r#"    <testcase classname="{classname}" name="{name}" time="{time:.3}"/>"#
            );
        } else {
            let reason = mask_secrets(&failure_reason(outcome), &report.secret_values);
            let details = mask_secrets(&failure_details(outcome), &report.secret_values);
            let _ = writeln!(
                xml,
                r#"    <testcase classname="{classname}" name="{name}" time="{time:.3}">"#
            );
            let _ = writeln!(
                xml,
                r#"      <failure message="{}">{}</failure>"#,
                xml_escape(&reason),
                xml_escape(&details)
            );
            let _ = writeln!(xml, "    </testcase>");
        }
    }
    let _ = writeln!(xml, "  </testsuite>");
    let _ = writeln!(xml, "</testsuites>");
    xml
}

fn failure_reason(outcome: &RequestOutcome) -> String {
    if let Some(error) = &outcome.error {
        return error.clone();
    }
    if outcome.status >= 400 {
        return format!("HTTP {}", outcome.status);
    }
    let failed: Vec<&str> = outcome
        .tests
        .iter()
        .filter(|t| !t.passed)
        .map(|t| t.name.as_str())
        .collect();
    if failed.is_empty() {
        "request failed".to_owned()
    } else {
        format!("failed tests: {}", failed.join(", "))
    }
}

fn failure_details(outcome: &RequestOutcome) -> String {
    let mut lines = Vec::new();
    if let Some(error) = &outcome.error {
        lines.push(error.clone());
    }
    if !outcome.skipped && outcome.status != 0 {
        lines.push(format!(
            "{} {} -> HTTP {}",
            outcome.method, outcome.name, outcome.status
        ));
    }
    for test in outcome.tests.iter().filter(|t| !t.passed) {
        lines.push(format!("failed test: {}", test.name));
    }
    lines.join("\n")
}

/// A self-contained HTML report: inline CSS, summary counts and a results
/// table, safe to open offline.
pub fn report_html(report: &RunReport) -> String {
    let mut html = String::new();
    let cancelled = if report.cancelled {
        " · cancelled"
    } else {
        ""
    };
    let summary = format!(
        r#"<p class="sub">{} iterations · {} requests · {} passed · {} failed · {} skipped{cancelled}</p>
<div class="summary">
  <div class="card"><div class="label">Total</div><div class="value">{}</div></div>
  <div class="card pass"><div class="label">Passed</div><div class="value">{}</div></div>
  <div class="card fail"><div class="label">Failed</div><div class="value">{}</div></div>
  <div class="card skip"><div class="label">Skipped</div><div class="value">{}</div></div>
</div>
"#,
        report.iterations.len(),
        report.total(),
        report.passed(),
        report.failed(),
        report.skipped(),
        report.total(),
        report.passed(),
        report.failed(),
        report.skipped(),
    );
    let _ = write!(
        html,
        r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Rustman Collection Run</title>
<style>{REPORT_CSS}</style>
</head>
<body>
<h1>Rustman Collection Run</h1>
{summary}"##
    );
    let outcomes: Vec<&RequestOutcome> = report.outcomes().collect();
    if outcomes.is_empty() {
        html.push_str("<div class=\"empty\">No requests ran.</div>\n");
    } else {
        html.push_str(
            "<table>\n<thead><tr><th>Iteration</th><th>Request</th><th>Status</th><th>Time</th><th>Size</th><th>Tests</th><th>Result</th></tr></thead>\n<tbody>\n",
        );
        for outcome in outcomes {
            html.push_str(&html_outcome_row(outcome, &report.secret_values));
        }
        html.push_str("</tbody>\n</table>\n");
    }
    html.push_str("</body>\n</html>\n");
    html
}

const REPORT_CSS: &str = r#"
:root { color-scheme: light dark; }
* { box-sizing: border-box; }
body { margin: 0; padding: 32px; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; background: #f5f6f8; color: #1d2330; }
h1 { font-size: 22px; margin: 0 0 8px; }
.sub { color: #667085; margin: 0 0 24px; font-size: 13px; }
.summary { display: flex; gap: 12px; flex-wrap: wrap; margin-bottom: 24px; }
.card { background: #fff; border: 1px solid #e3e6ec; border-radius: 8px; padding: 14px 18px; min-width: 110px; }
.card .label { font-size: 11px; text-transform: uppercase; letter-spacing: .06em; color: #667085; }
.card .value { font-size: 24px; font-weight: 600; margin-top: 4px; }
.card.pass .value { color: #12805c; }
.card.fail .value { color: #c0353c; }
.card.skip .value { color: #9a6700; }
table { width: 100%; border-collapse: collapse; background: #fff; border: 1px solid #e3e6ec; border-radius: 8px; overflow: hidden; }
th, td { text-align: left; padding: 10px 12px; border-bottom: 1px solid #eef0f4; font-size: 13px; vertical-align: top; }
th { background: #f0f2f6; font-size: 11px; text-transform: uppercase; letter-spacing: .05em; color: #5b6472; }
tr:last-child td { border-bottom: 0; }
.badge { display: inline-block; padding: 2px 8px; border-radius: 999px; font-size: 11px; font-weight: 600; }
.badge.pass { background: #e3f5ee; color: #12805c; }
.badge.fail { background: #fdecee; color: #c0353c; }
.badge.skip { background: #fff4d6; color: #9a6700; }
.mono { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 12px; }
.error { color: #c0353c; font-size: 12px; margin-top: 4px; white-space: pre-wrap; }
.tests { font-size: 12px; margin-top: 4px; color: #5b6472; }
.tests .failed { color: #c0353c; }
.empty { padding: 32px; text-align: center; color: #667085; background: #fff; border: 1px solid #e3e6ec; border-radius: 8px; }
"#;

fn html_outcome_row(outcome: &RequestOutcome, secrets: &[String]) -> String {
    let badge = if outcome.skipped {
        ("skip", "Skipped")
    } else if outcome.passed {
        ("pass", "Passed")
    } else {
        ("fail", "Failed")
    };
    let status = if outcome.skipped {
        "SKIP".to_owned()
    } else if outcome.status == 0 {
        "ERR".to_owned()
    } else {
        outcome.status.to_string()
    };
    let tests = if outcome.tests.is_empty() {
        String::new()
    } else {
        let items: Vec<String> = outcome
            .tests
            .iter()
            .map(|t| {
                let class = if t.passed { "passed" } else { "failed" };
                format!(
                    r#"<span class="{class}">{} {}</span>"#,
                    if t.passed { "✓" } else { "✗" },
                    html_escape(&mask_secrets(&t.name, secrets))
                )
            })
            .collect();
        format!(r#"<div class="tests">{}</div>"#, items.join(" · "))
    };
    let error = if outcome.passed || outcome.skipped {
        String::new()
    } else {
        let reason = outcome
            .error
            .clone()
            .unwrap_or_else(|| failure_reason(outcome));
        format!(
            r#"<div class="error">{}</div>"#,
            html_escape(&mask_secrets(&reason, secrets))
        )
    };
    let skipped_note = if outcome.skipped {
        let label = outcome.skip_reason.map_or("SSE", SkipReason::label);
        format!("<div class=\"tests\">skipped ({label})</div>")
    } else {
        String::new()
    };
    format!(
        "<tr><td>{}</td><td><span class=\"mono\">{}</span> {} <div class=\"mono\" style=\"color:#667085;margin-top:2px\">{}</div></td><td class=\"mono\">{}</td><td>{} ms</td><td>{}</td><td>{}</td><td><span class=\"badge {}\">{}</span>{}{}</td></tr>\n",
        outcome.iteration,
        html_escape(outcome.method.as_str()),
        html_escape(&mask_secrets(&outcome.name, secrets)),
        html_escape(&mask_secrets(&outcome.url, secrets)),
        html_escape(&status),
        outcome.duration_ms,
        crate::text::human_size(outcome.size),
        tests,
        badge.0,
        badge.1,
        error,
        skipped_note
    )
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::future::ready;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};

    use super::*;
    use crate::domain::collection::{
        Collection, CollectionProxy, CollectionScripts, CollectionSettings, ProxyMode, ScriptFlow,
    };
    use crate::domain::environment::EnvVariable;
    use crate::domain::group::{Group, ImportedGroup};
    use crate::domain::headers::Headers;
    use crate::domain::proxy::ProxyEndpoint;
    use crate::domain::resolved::ResolvedRequest;
    use crate::run::{BodySize, SendOptions, TransportError};
    use crate::script::{Effect, ScriptError, ScriptInput};

    #[derive(Default)]
    struct FakeHost {
        effects: Mutex<Vec<(String, Vec<Effect>)>>,
        inputs: Mutex<Vec<(String, ScriptInput)>>,
    }

    impl FakeHost {
        fn with(mut self, source: &str, effects: Vec<Effect>) -> Self {
            self.effects
                .get_mut()
                .unwrap()
                .push((source.to_owned(), effects));
            self
        }

        fn sources(&self) -> Vec<String> {
            self.inputs
                .lock()
                .unwrap()
                .iter()
                .map(|(source, _)| source.clone())
                .collect()
        }

        fn inputs(&self) -> Vec<ScriptInput> {
            self.inputs
                .lock()
                .unwrap()
                .iter()
                .map(|(_, input)| input.clone())
                .collect()
        }
    }

    impl ScriptHost for FakeHost {
        fn run(&self, source: &str, input: ScriptInput) -> Result<Vec<Effect>, ScriptError> {
            self.inputs.lock().unwrap().push((source.to_owned(), input));
            for (name, effects) in &*self.effects.lock().unwrap() {
                if name == source {
                    return Ok(effects.clone());
                }
            }
            if source == "fail" {
                return Err(ScriptError::new("boom"));
            }
            Ok(Vec::new())
        }
    }

    #[derive(Clone)]
    struct FakeTransport {
        status: Arc<Mutex<VecDeque<u16>>>,
        sent: Arc<Mutex<Vec<String>>>,
        proxies: Arc<Mutex<Vec<ResolvedProxy>>>,
        oauth2: Arc<Mutex<BTreeMap<String, String>>>,
    }

    impl FakeTransport {
        fn new(status: impl IntoIterator<Item = u16>) -> Self {
            Self {
                status: Arc::new(Mutex::new(status.into_iter().collect())),
                sent: Arc::new(Mutex::new(Vec::new())),
                proxies: Arc::new(Mutex::new(Vec::new())),
                oauth2: Arc::new(Mutex::new(BTreeMap::new())),
            }
        }
        fn status_for(&self) -> u16 {
            self.status.lock().unwrap().pop_front().unwrap_or(200)
        }
        fn sent(&self) -> Vec<String> {
            self.sent.lock().unwrap().clone()
        }
        fn proxies(&self) -> Vec<ResolvedProxy> {
            self.proxies.lock().unwrap().clone()
        }
    }

    impl HttpTransport for FakeTransport {
        fn send(
            &self,
            request: ResolvedRequest<'_>,
            options: &SendOptions,
        ) -> impl Future<Output = Result<crate::run::Response, TransportError>> + Send {
            self.sent.lock().unwrap().push(request.full_url());
            self.proxies.lock().unwrap().push(options.proxy.clone());
            let status = self.status_for();
            ready(Ok(crate::run::Response {
                status,
                reason: "OK".into(),
                headers: Headers::default(),
                body: b"ok".to_vec(),
                truncated: false,
                size: BodySize {
                    wire: 2,
                    decoded: 2,
                },
                redirects: Vec::new(),
            }))
        }

        fn oauth2_tokens(&self) -> BTreeMap<String, String> {
            self.oauth2.lock().unwrap().clone()
        }
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
                return out;
            }
        }
    }

    fn request(id: &str, collection: &str, name: &str) -> SavedRequest {
        let mut r = SavedRequest::new_in(collection.to_owned(), name.to_owned());
        r.id = id.to_owned();
        r.url = format!("https://example.test/{id}");
        r
    }

    #[test]
    fn oauth2_variables_use_saved_tokens_and_fetched_cache_tokens_win() {
        let mut collection = Collection::new("C".into());
        collection.id = "c".into();
        let mut oauth = request("oauth", "c", "OAuth");
        oauth.auth_type = AuthType::OAuth2;
        oauth.oauth2_token_id = "shared".into();
        oauth.oauth2_access_token = "saved-token".into();
        let mut other = request("other", "c", "Other");
        other.url = "https://example.test/{{$oauth2.shared.access_token}}".into();
        let plan = RunPlan {
            collections: vec![ImportedCollection::from_parts(
                collection,
                &[],
                &[oauth, other.clone()],
            )],
            requests: vec![other],
            ..RunPlan::default()
        };

        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport.clone(), SendOptions::default());
        block_on(run_collection(
            &runner,
            &FakeHost::default(),
            &plan,
            None,
            &RunControl::new(),
            |_| {},
        ));
        assert_eq!(transport.sent(), ["https://example.test/saved-token"]);

        let transport = FakeTransport::new([]);
        transport
            .oauth2
            .lock()
            .unwrap()
            .insert("shared".into(), "fetched-token".into());
        let runner = Runner::new(transport.clone(), SendOptions::default());
        block_on(run_collection(
            &runner,
            &FakeHost::default(),
            &plan,
            None,
            &RunControl::new(),
            |_| {},
        ));
        assert_eq!(transport.sent(), ["https://example.test/fetched-token"]);
    }

    #[test]
    fn csv_parses_quotes_commas_newlines_bom_and_short_rows() {
        let text = "\u{feff}name,note,empty\r\n\"a,b\",\"he said \"\"hi\"\"\",\r\n\"line\nnext\",plain,\r\n";
        let rows = parse_csv(text).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["name"], "a,b");
        assert_eq!(rows[0]["note"], "he said \"hi\"");
        assert_eq!(rows[0]["empty"], "");
        assert_eq!(rows[1]["name"], "line\nnext");
        assert_eq!(rows[1]["note"], "plain");
        assert_eq!(rows[1]["empty"], "");
    }

    #[test]
    fn csv_rejects_bad_quotes_and_extra_fields() {
        assert!(parse_csv("a,b\n\"oops,1\n").is_err());
        let err = parse_csv("a,b\n1,2,3\n").unwrap_err();
        assert!(err.contains("row 2"), "{err}");
    }

    #[test]
    fn json_rows_stringify_scalars_and_nested_values() {
        let rows = parse_json_rows(
            r#"[{"id":"1","n":42,"ok":true,"nil":null,"list":[1,2],"obj":{"a":1}}]"#,
        )
        .unwrap();
        assert_eq!(rows[0]["id"], "1");
        assert_eq!(rows[0]["n"], "42");
        assert_eq!(rows[0]["ok"], "true");
        assert_eq!(rows[0]["nil"], "");
        assert_eq!(rows[0]["list"], "[1,2]");
        assert_eq!(rows[0]["obj"], "{\"a\":1}");
        assert!(parse_json_rows("[1,2]").unwrap_err().contains("item 1"));
        assert!(parse_json_rows("{\"a\":1}").unwrap_err().contains("array"));
    }

    #[test]
    fn effective_tags_inherit_collection_folders_and_request() {
        let mut collection = Collection::new("C".into());
        collection.tags = vec!["collection".into(), " shared ".into(), String::new()];
        let mut outer = ImportedGroup {
            id: "outer".into(),
            parent_id: collection.id.clone(),
            parent_is_collection: true,
            name: "Outer".into(),
            description: String::new(),
            sort_order: 0,
            requests: Vec::new(),
            groups: vec![ImportedGroup {
                id: "inner".into(),
                parent_id: "outer".into(),
                parent_is_collection: false,
                name: "Inner".into(),
                description: String::new(),
                sort_order: 0,
                requests: Vec::new(),
                groups: Vec::new(),
                variables: Vec::new(),
                auth: None,
                tags: vec!["inner".into(), "shared".into()],
                scripts: Scripts::default(),
            }],
            variables: Vec::new(),
            auth: None,
            tags: vec!["outer".into()],
            scripts: Scripts::default(),
        };
        let mut req = SavedRequest::new_in(collection.id.clone(), "R".into());
        req.group_id = Some("inner".into());
        req.tags = vec!["request".into(), "shared".into()];
        outer.requests = Vec::new();
        let ic = ImportedCollection {
            collection,
            requests: vec![req.clone()],
            groups: vec![outer],
        };
        assert_eq!(
            effective_tags(&ic, &req),
            ["collection", "shared", "outer", "inner", "request"]
        );
    }

    #[test]
    fn tag_filters_include_any_and_exclude_any() {
        let mut c = Collection::new("C".into());
        c.id = "c".into();
        c.tags = vec!["smoke".into()];
        let mut a = request("a", "c", "A");
        a.tags = vec!["fast".into()];
        let mut b = request("b", "c", "B");
        b.tags = vec!["slow".into()];
        let ic = ImportedCollection::from_parts(c, &[], &[a.clone(), b.clone()]);
        let plan = RunPlan {
            collections: vec![ic],
            requests: vec![a.clone(), b.clone()],
            tags: vec!["fast".into(), "smoke".into()],
            exclude_tags: vec!["slow".into()],
            ..RunPlan::default()
        };
        let selected: Vec<&str> = plan
            .selected_requests()
            .into_iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(selected, ["a"]);
    }

    #[test]
    fn iterations_use_data_rows_and_runtime_overrides_data() {
        let plan = RunPlan {
            iteration_count: None,
            data: vec![
                BTreeMap::from([("id".into(), "1".into())]),
                BTreeMap::from([("id".into(), "2".into())]),
            ],
            runtime: BTreeMap::from([("id".into(), "cli".into())]),
            ..RunPlan::default()
        };
        assert_eq!(plan.iterations(), 2);
        assert_eq!(plan.data_for(1)["id"], "1");
        assert_eq!(plan.data_for(2)["id"], "2");
        assert_eq!(plan.data_for(3)["id"], "1");
        let runtime = iteration_runtime(&plan.data_for(1), &plan.runtime);
        assert_eq!(runtime["id"], "cli");
    }

    #[test]
    fn a_sequential_run_runs_iterations_and_carries_env() {
        let host = FakeHost::default().with(
            "set",
            vec![Effect::SetEnv {
                name: "token".into(),
                value: "next".into(),
            }],
        );
        let mut first = request("a", "c", "A");
        first.pre_request_script = "set".into();
        let mut second = request("b", "c", "B");
        second.url = "https://example.test/{{token}}".into();
        let mut c = Collection::new("C".into());
        c.id = "c".into();
        let ic = ImportedCollection::from_parts(c, &[], &[first.clone(), second.clone()]);
        let plan = RunPlan {
            collections: vec![ic],
            requests: vec![first, second],
            data: vec![BTreeMap::from([("run".into(), "1".into())])],
            ..RunPlan::default()
        };
        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport.clone(), SendOptions::default());
        let mut env = AppEnvironment::new("e".into(), "e".into());
        let control = RunControl::new();
        let mut seen = Vec::new();
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            Some(&mut env),
            &control,
            |o| seen.push(o.name.clone()),
        ));
        assert_eq!(report.total(), 2);
        assert_eq!(report.failed(), 0);
        assert_eq!(seen, ["A", "B"]);
        assert_eq!(env.get("token"), Some("next"));
        assert!(report.env_changed);
        assert_eq!(
            transport.sent(),
            ["https://example.test/a", "https://example.test/next"]
        );
    }

    #[test]
    fn a_parallel_run_keeps_report_order_and_merges_env_in_iteration_order() {
        let host = FakeHost::default();
        let mut c = Collection::new("C".into());
        c.id = "c".into();
        let req = request("a", "c", "A");
        let ic = ImportedCollection::from_parts(c, &[], std::slice::from_ref(&req));
        let plan = RunPlan {
            collections: vec![ic],
            requests: vec![req],
            iteration_count: Some(4),
            concurrency: 2,
            ..RunPlan::default()
        };
        let runner = Runner::new(FakeTransport::new([]), SendOptions::default());
        let control = RunControl::new();
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &control,
            |_| {},
        ));
        assert_eq!(report.total(), 4);
        let iterations: Vec<usize> = report.outcomes().map(|o| o.iteration).collect();
        assert_eq!(iterations, [1, 2, 3, 4]);
    }

    #[test]
    fn paused_and_cancelled_runs_stop_starting_requests() {
        let host = FakeHost::default();
        let mut c = Collection::new("C".into());
        c.id = "c".into();
        let a = request("a", "c", "A");
        let b = request("b", "c", "B");
        let ic = ImportedCollection::from_parts(c, &[], &[a.clone(), b.clone()]);
        let plan = RunPlan {
            collections: vec![ic],
            requests: vec![a, b],
            iteration_count: Some(5),
            ..RunPlan::default()
        };
        let runner = Runner::new(FakeTransport::new([]), SendOptions::default());
        let control = RunControl::new();
        control.pause();
        let mut cx = Context::from_waker(Waker::noop());
        {
            // A paused run waits before starting; cancelling wakes and ends it.
            let mut run = std::pin::pin!(run_collection(
                &runner,
                &host,
                &plan,
                None,
                &control,
                |_| {}
            ));
            assert!(run.as_mut().poll(&mut cx).is_pending());
            control.cancel();
            let report = match run.as_mut().poll(&mut cx) {
                Poll::Ready(report) => report,
                Poll::Pending => panic!("cancel did not wake the run"),
            };
            assert_eq!(report.total(), 0);
            assert!(report.cancelled);
        }
        // A paused run that is resumed runs normally.
        let control = RunControl::new();
        control.pause();
        control.resume();
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &control,
            |_| {},
        ));
        assert_eq!(report.total(), 10);
    }

    #[test]
    fn reports_include_iterations_and_escape() {
        let mut c = Collection::new("C".into());
        c.id = "c".into();
        let mut req = request("a", "c", "A & <B>");
        req.url = "https://example.test/a?api_key=secret".into();
        let ic = ImportedCollection::from_parts(c, &[], &[req.clone()]);
        let plan = RunPlan {
            collections: vec![ic],
            requests: vec![req],
            data: vec![BTreeMap::from([("id".into(), "7".into())])],
            ..RunPlan::default()
        };
        let host = FakeHost::default();
        let runner = Runner::new(FakeTransport::new([500]), SendOptions::default());
        let control = RunControl::new();
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &control,
            |_| {},
        ));
        let json: serde_json::Value = serde_json::from_str(&report_json(&report)).unwrap();
        assert_eq!(json["total"], 1);
        assert_eq!(json["failed"], 1);
        assert_eq!(json["requests"][0]["iteration"], 1);
        assert_eq!(json["requests"][0]["iteration_data"]["id"], "7");
        assert_eq!(json["iterations"][0]["iteration"], 1);
        let junit = report_junit(&report);
        assert!(junit.contains("A &amp; &lt;B&gt;"), "{junit}");
        let html = report_html(&report);
        assert!(html.contains("A &amp; &lt;B&gt;"), "{html}");
        assert!(html.contains("HTTP 500"), "{html}");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn folder_scripts_run_in_chain_order_and_the_flow_switches_post_and_test_order() {
        let make_plan = |flow: ScriptFlow| {
            let mut c = Collection::new("C".into());
            c.id = "c".into();
            c.settings = Some(Box::new(CollectionSettings {
                scripts: CollectionScripts {
                    pre_request: "collection pre".into(),
                    post_response: "collection post".into(),
                },
                tests: "collection tests".into(),
                script_flow: flow,
                ..CollectionSettings::default()
            }));
            let mut outer = Group::new(c.id.clone(), true, "Outer".into(), 0);
            outer.id = "outer".into();
            outer.scripts = Scripts {
                pre_request: "outer pre".into(),
                post_response: "outer post".into(),
                test: "outer test".into(),
            };
            let mut inner = Group::new(outer.id.clone(), false, "Inner".into(), 0);
            inner.id = "inner".into();
            inner.scripts = Scripts {
                pre_request: "inner pre".into(),
                post_response: "inner post".into(),
                test: "inner test".into(),
            };
            let mut req = request("a", "c", "A");
            req.group_id = Some("inner".into());
            req.pre_request_script = "request pre".into();
            req.post_response_script = "request post".into();
            req.test_script = "request test".into();
            let ic = ImportedCollection::from_parts(c, &[outer, inner], std::slice::from_ref(&req));
            RunPlan {
                collections: vec![ic],
                requests: vec![req],
                ..RunPlan::default()
            }
        };

        let host = FakeHost::default().with(
            "outer pre",
            vec![Effect::SetUrl("https://example.test/outer".into())],
        );
        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport.clone(), SendOptions::default());
        let plan = make_plan(ScriptFlow::Sandwich);
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &RunControl::new(),
            |_| {},
        ));
        assert_eq!(report.failed(), 0);
        assert_eq!(transport.sent(), ["https://example.test/outer"]);
        assert_eq!(
            host.sources(),
            [
                "collection pre",
                "outer pre",
                "inner pre",
                "request pre",
                "request post",
                "inner post",
                "outer post",
                "collection post",
                "request test",
                "inner test",
                "outer test",
                "collection tests"
            ]
        );

        let host = FakeHost::default();
        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport, SendOptions::default());
        let plan = make_plan(ScriptFlow::Sequential);
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &RunControl::new(),
            |_| {},
        ));
        assert_eq!(report.failed(), 0);
        assert_eq!(
            host.sources(),
            [
                "collection pre",
                "outer pre",
                "inner pre",
                "request pre",
                "collection post",
                "outer post",
                "inner post",
                "request post",
                "collection tests",
                "outer test",
                "inner test",
                "request test"
            ]
        );
    }

    #[test]
    fn skip_request_skips_the_send_and_reports_a_script_reason() {
        let mut skipped = request("a", "c", "Skip me");
        skipped.pre_request_script = "skip".into();
        skipped.post_response_script = "must not run".into();
        skipped.test_script = "must not run either".into();
        let sent = request("b", "c", "Send me");
        let mut c = Collection::new("C".into());
        c.id = "c".into();
        let ic = ImportedCollection::from_parts(c, &[], &[skipped.clone(), sent.clone()]);
        let plan = RunPlan {
            collections: vec![ic],
            requests: vec![skipped, sent],
            ..RunPlan::default()
        };
        let host = FakeHost::default().with("skip", vec![Effect::SkipRequest]);
        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport.clone(), SendOptions::default());
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &RunControl::new(),
            |_| {},
        ));
        assert_eq!(
            (report.total(), report.skipped(), report.failed()),
            (2, 1, 0)
        );
        let outcomes: Vec<&RequestOutcome> = report.outcomes().collect();
        assert!(outcomes[0].skipped);
        assert!(outcomes[0].passed);
        assert_eq!(outcomes[0].skip_reason, Some(SkipReason::Script));
        assert!(outcomes[0].response.is_none());
        assert!(outcomes[0].tests.is_empty());
        assert!(!outcomes[1].skipped);
        assert_eq!(outcomes[1].skip_reason, None);
        assert_eq!(transport.sent(), ["https://example.test/b"]);
        assert_eq!(
            host.sources(),
            ["skip"],
            "response scripts of a skipped request don't run"
        );

        let json: serde_json::Value = serde_json::from_str(&report_json(&report)).unwrap();
        assert_eq!(json["requests"][0]["skipped"], true);
        assert_eq!(json["requests"][0]["skip_reason"], "script");
        assert!(json["requests"][1].get("skip_reason").is_none());
        assert!(report_junit(&report).contains(r#"<skipped message="skipped (script)"/>"#));
        assert!(report_html(&report).contains("skipped (script)"));
    }

    #[test]
    fn next_request_jumps_to_the_exact_name_and_null_stops_the_run() {
        let make_plan = |script: &str| {
            let mut a = request("a", "c", "A");
            a.test_script = script.into();
            let b = request("b", "c", "B");
            let c = request("c", "c", "C");
            let mut collection = Collection::new("C".into());
            collection.id = "c".into();
            let ic =
                ImportedCollection::from_parts(collection, &[], &[a.clone(), b.clone(), c.clone()]);
            RunPlan {
                collections: vec![ic],
                requests: vec![a, b, c],
                ..RunPlan::default()
            }
        };

        let host = FakeHost::default().with("jump", vec![Effect::SetNextRequest(Some("C".into()))]);
        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport.clone(), SendOptions::default());
        let plan = make_plan("jump");
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &RunControl::new(),
            |_| {},
        ));
        assert_eq!(
            transport.sent(),
            ["https://example.test/a", "https://example.test/c"]
        );
        let names: Vec<&str> = report.outcomes().map(|o| o.name.as_str()).collect();
        assert_eq!(names, ["A", "C"]);

        let host = FakeHost::default().with("stop", vec![Effect::SetNextRequest(None)]);
        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport.clone(), SendOptions::default());
        let plan = make_plan("stop");
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &RunControl::new(),
            |_| {},
        ));
        assert_eq!(transport.sent(), ["https://example.test/a"]);
        let names: Vec<&str> = report.outcomes().map(|o| o.name.as_str()).collect();
        assert_eq!(names, ["A"]);

        let host = FakeHost::default().with("bad", vec![Effect::SetNextRequest(Some("c".into()))]);
        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport.clone(), SendOptions::default());
        let plan = make_plan("bad");
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &RunControl::new(),
            |_| {},
        ));
        assert_eq!(
            transport.sent(),
            ["https://example.test/a"],
            "a name that matches no request stops the run"
        );
        assert_eq!(report.total(), 1);
    }

    #[test]
    fn stop_execution_stops_the_run_before_later_requests_and_iterations() {
        let mut a = request("a", "c", "A");
        a.test_script = "halt".into();
        let b = request("b", "c", "B");
        let mut collection = Collection::new("C".into());
        collection.id = "c".into();
        let ic = ImportedCollection::from_parts(collection, &[], &[a.clone(), b.clone()]);
        let plan = RunPlan {
            collections: vec![ic],
            requests: vec![a, b],
            iteration_count: Some(2),
            ..RunPlan::default()
        };
        let host = FakeHost::default().with("halt", vec![Effect::StopExecution]);
        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport.clone(), SendOptions::default());
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &RunControl::new(),
            |_| {},
        ));
        assert_eq!(transport.sent(), ["https://example.test/a"]);
        assert_eq!(report.total(), 1);
        assert_eq!(report.outcomes().next().unwrap().name, "A");
    }

    #[test]
    fn runtime_variables_carry_across_requests_and_iterations_with_iteration_data() {
        let mut a = request("a", "c", "A");
        a.test_script = "remember".into();
        let mut b = request("b", "c", "B");
        b.url = "https://example.test/{{token}}".into();
        b.pre_request_script = "read".into();
        let mut collection = Collection::new("C".into());
        collection.id = "c".into();
        let ic = ImportedCollection::from_parts(collection, &[], &[a.clone(), b.clone()]);
        let plan = RunPlan {
            collections: vec![ic],
            requests: vec![a, b],
            data: vec![
                BTreeMap::from([("id".into(), "1".into())]),
                BTreeMap::from([("id".into(), "2".into())]),
            ],
            ..RunPlan::default()
        };
        let host = FakeHost::default().with(
            "remember",
            vec![Effect::SetRuntimeVar {
                name: "token".into(),
                value: "from-a".into(),
            }],
        );
        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport.clone(), SendOptions::default());
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &RunControl::new(),
            |_| {},
        ));
        assert_eq!(report.total(), 4);
        assert_eq!(
            transport.sent(),
            [
                "https://example.test/a",
                "https://example.test/from-a",
                "https://example.test/a",
                "https://example.test/from-a"
            ]
        );
        assert_eq!(host.sources(), ["remember", "read", "remember", "read"]);
        let inputs = host.inputs();
        assert_eq!(
            inputs[0].iteration_data,
            [("id".to_owned(), "1".to_owned())]
        );
        assert_eq!(
            inputs[2].iteration_data,
            [("id".to_owned(), "2".to_owned())]
        );
        assert!(
            inputs[2]
                .env
                .contains(&("token".to_owned(), "from-a".to_owned())),
            "a runtime variable set in iteration 1 is visible in iteration 2"
        );
        assert!(
            inputs[3]
                .env
                .contains(&("token".to_owned(), "from-a".to_owned()))
        );
    }

    #[test]
    fn collection_variable_writes_are_reported_and_seen_by_later_requests() {
        let mut a = request("a", "c", "A");
        a.test_script = "write".into();
        let mut b = request("b", "c", "B");
        b.url = "https://example.test/{{tenant}}".into();
        b.pre_request_script = "read".into();
        let mut collection = Collection::new("C".into());
        collection.id = "c".into();
        collection.variables = vec![EnvVariable::new("tenant".into(), "old".into())];
        let ic = ImportedCollection::from_parts(collection, &[], &[a.clone(), b.clone()]);
        let plan = RunPlan {
            collections: vec![ic],
            requests: vec![a, b],
            ..RunPlan::default()
        };
        let host = FakeHost::default().with(
            "write",
            vec![Effect::SetCollectionVar {
                name: "tenant".into(),
                value: "42".into(),
            }],
        );
        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport.clone(), SendOptions::default());
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &RunControl::new(),
            |_| {},
        ));
        assert_eq!(
            transport.sent(),
            ["https://example.test/a", "https://example.test/42"]
        );
        assert_eq!(
            report.collection_vars_changed,
            BTreeMap::from([(
                "c".to_owned(),
                BTreeMap::from([("tenant".to_owned(), "42".to_owned())])
            )])
        );
        let inputs = host.inputs();
        assert!(
            inputs[1]
                .env
                .contains(&("tenant".to_owned(), "42".to_owned()))
        );
    }

    #[test]
    fn parallel_iterations_honor_next_request_and_stop_execution() {
        let mut a = request("a", "c", "A");
        a.test_script = "jump".into();
        let b = request("b", "c", "B");
        let mut c = request("c", "c", "C");
        c.test_script = "halt".into();
        let d = request("d", "c", "D");
        let mut collection = Collection::new("C".into());
        collection.id = "c".into();
        let ic = ImportedCollection::from_parts(
            collection,
            &[],
            &[a.clone(), b.clone(), c.clone(), d.clone()],
        );
        let plan = RunPlan {
            collections: vec![ic],
            requests: vec![a, b, c, d],
            iteration_count: Some(2),
            concurrency: 2,
            ..RunPlan::default()
        };
        let host = FakeHost::default()
            .with(
                "jump",
                vec![
                    Effect::SetNextRequest(Some("C".into())),
                    Effect::SetCollectionVar {
                        name: "tenant".into(),
                        value: "42".into(),
                    },
                ],
            )
            .with("halt", vec![Effect::StopExecution]);
        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport.clone(), SendOptions::default());
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &RunControl::new(),
            |_| {},
        ));
        let sent = transport.sent();
        assert_eq!(sent.len(), 4, "{sent:?}");
        assert!(
            sent.iter()
                .all(|url| url != "https://example.test/b" && url != "https://example.test/d")
        );
        assert_eq!(
            report
                .outcomes()
                .map(|o| o.name.as_str())
                .collect::<Vec<_>>(),
            ["A", "C", "A", "C"]
        );
        assert_eq!(
            report.collection_vars_changed.get("c"),
            Some(&BTreeMap::from([("tenant".to_owned(), "42".to_owned())]))
        );
    }

    #[test]
    fn collection_proxy_modes_resolve_against_the_global_proxy() {
        fn endpoint(hostname: &str) -> ProxyEndpoint {
            ProxyEndpoint {
                protocol: "http".into(),
                hostname: hostname.into(),
                port: "8080".into(),
                username: String::new(),
                password: String::new(),
                auth_enabled: false,
                bypass_proxy: String::new(),
            }
        }
        let global = ResolvedProxy::Custom(endpoint("global.proxy"));
        let make = |id: &str, name: &str, proxy: Option<CollectionProxy>| {
            let mut collection = Collection::new(name.into());
            collection.id = id.into();
            if let Some(proxy) = proxy {
                collection.settings = Some(Box::new(CollectionSettings {
                    proxy,
                    ..CollectionSettings::default()
                }));
            }
            let req = request(id, id, name);
            (
                ImportedCollection::from_parts(collection, &[], std::slice::from_ref(&req)),
                req,
            )
        };
        let (inherit, req_inherit) = make("inherit", "Inherit", None);
        let (off, req_off) = make(
            "off",
            "Off",
            Some(CollectionProxy {
                mode: ProxyMode::Off,
                ..CollectionProxy::default()
            }),
        );
        let (custom, req_custom) = make(
            "custom",
            "Custom",
            Some(CollectionProxy {
                mode: ProxyMode::Custom,
                hostname: "local.proxy".into(),
                port: "3128".into(),
                ..CollectionProxy::default()
            }),
        );
        let plan = RunPlan {
            collections: vec![inherit, off, custom],
            requests: vec![req_inherit, req_off, req_custom],
            global_proxy: global.clone(),
            ..RunPlan::default()
        };
        let transport = FakeTransport::new([]);
        let runner = Runner::new(transport.clone(), SendOptions::default());
        let host = FakeHost::default();
        let control = RunControl::new();
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            None,
            &control,
            |_| {},
        ));
        assert_eq!(report.failed(), 0);
        assert_eq!(
            transport.proxies(),
            [
                global,
                ResolvedProxy::Off,
                ResolvedProxy::Custom(ProxyEndpoint {
                    protocol: "http".into(),
                    hostname: "local.proxy".into(),
                    port: "3128".into(),
                    username: String::new(),
                    password: String::new(),
                    auth_enabled: false,
                    bypass_proxy: String::new(),
                }),
            ]
        );
    }

    #[test]
    fn reports_mask_secret_variable_and_dotenv_values() {
        let mut collection = Collection::new("C".into());
        collection.id = "c".into();
        collection.variables = vec![crate::domain::environment::EnvVariable {
            secret: true,
            ..crate::domain::environment::EnvVariable::new("token".into(), "s3cret-token".into())
        }];
        let mut req = request("a", "c", "Leaks s3cret-token env-secret-value");
        req.url = "https://{{host}}/a".into();
        let ic = ImportedCollection::from_parts(collection, &[], &[req.clone()]);
        let plan = RunPlan {
            collections: vec![ic],
            requests: vec![req],
            dotenv: BTreeMap::from([(
                "c".into(),
                BTreeMap::from([("host".into(), "secret-host.test".into())]),
            )]),
            ..RunPlan::default()
        };
        let mut env = AppEnvironment {
            id: "e".into(),
            name: "Local".into(),
            variables: vec![crate::domain::environment::EnvVariable {
                secret: true,
                ..crate::domain::environment::EnvVariable::new(
                    "env_token".into(),
                    "env-secret-value".into(),
                )
            }],
            is_active: true,
            color: None,
            parent_id: None,
        };
        let host = FakeHost::default();
        let runner = Runner::new(FakeTransport::new([500]), SendOptions::default());
        let control = RunControl::new();
        let report = block_on(run_collection(
            &runner,
            &host,
            &plan,
            Some(&mut env),
            &control,
            |_| {},
        ));
        assert_eq!(report.secret_values.len(), 3);
        let json: serde_json::Value = serde_json::from_str(&report_json(&report)).unwrap();
        assert_eq!(json["requests"][0]["name"], "Leaks **** ****", "{json}");
        assert_eq!(json["requests"][0]["url"], "https://****/a", "{json}");
        let junit = report_junit(&report);
        assert!(junit.contains("Leaks **** ****"), "{junit}");
        assert!(!junit.contains("s3cret-token"), "{junit}");
        assert!(!junit.contains("secret-host.test"), "{junit}");
        let html = report_html(&report);
        assert!(html.contains("Leaks **** ****"), "{html}");
        assert!(!html.contains("env-secret-value"), "{html}");
        assert!(!html.contains("secret-host.test"), "{html}");
    }
}
