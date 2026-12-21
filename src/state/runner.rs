//! Transient state of the collection runner dialog and its background run.

use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rustman_core::domain::environment::AppEnvironment;
use rustman_core::runner::{DataRow, RequestOutcome, RunControl, RunReport};
use tokio::sync::mpsc;

/// Where a background run sends each completed request for the UI
/// subscription to forward.
pub type RunnerReceiver = Arc<Mutex<Option<mpsc::UnboundedReceiver<RequestOutcome>>>>;

/// One collection in the runner's picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerCollectionChoice {
    pub id: String,
    pub name: String,
}

impl fmt::Display for RunnerCollectionChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

/// One environment in the runner's picker; `id` is `None` for "No
/// environment".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerEnvChoice {
    pub id: Option<String>,
    pub name: String,
}

impl fmt::Display for RunnerEnvChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

/// The report formats the runner can save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportFormat {
    Json,
    Junit,
    Html,
}

impl ReportFormat {
    pub const ALL: [ReportFormat; 3] = [ReportFormat::Json, ReportFormat::Junit, ReportFormat::Html];

    pub fn label(self) -> &'static str {
        match self {
            ReportFormat::Json => "JSON",
            ReportFormat::Junit => "JUnit",
            ReportFormat::Html => "HTML",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            ReportFormat::Json => "json",
            ReportFormat::Junit => "xml",
            ReportFormat::Html => "html",
        }
    }

    pub fn file_name(self) -> String {
        format!("rustman-run-report.{}", self.extension())
    }

    pub fn render(self, report: &RunReport) -> String {
        match self {
            ReportFormat::Json => format!("{}\n", rustman_core::runner::report_json(report)),
            ReportFormat::Junit => rustman_core::runner::report_junit(report),
            ReportFormat::Html => rustman_core::runner::report_html(report),
        }
    }
}

/// What the background runner task hands back when the run ends.
#[derive(Debug, Clone)]
pub struct RunnerFinished {
    pub report: RunReport,
    pub env: Option<AppEnvironment>,
    pub env_id: Option<String>,
}

/// Which lifecycle stage the runner dialog is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunnerPhase {
    #[default]
    Idle,
    Running,
    Paused,
    Stopping,
    Done,
}

impl RunnerPhase {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            RunnerPhase::Running | RunnerPhase::Paused | RunnerPhase::Stopping
        )
    }
}

#[derive(Debug)]
pub struct RunnerState {
    pub open: bool,
    pub collection_id: Option<String>,
    pub selected: HashSet<String>,
    pub environment_id: Option<String>,
    /// Whether the user (or the first open) has settled the environment pick,
    /// so reopening doesn't override an explicit "No environment".
    pub environment_chosen: bool,
    /// Blank means all data rows (or one iteration without data).
    pub iterations: String,
    pub data_path: Option<PathBuf>,
    pub data_rows: Vec<DataRow>,
    pub data_error: Option<String>,
    pub tags: String,
    pub exclude_tags: String,
    pub parallel: bool,
    pub concurrency: String,
    pub phase: RunnerPhase,
    pub generation: u64,
    pub jobs: crate::jobs::JobManager,
    pub control: Option<Arc<RunControl>>,
    pub receiver: Option<RunnerReceiver>,
    pub started_at: Option<Instant>,
    /// How many request outcomes the current run should produce, when known.
    pub planned_total: usize,
    pub outcomes: Vec<RequestOutcome>,
    pub report: Option<RunReport>,
    pub cancelled: bool,
    pub env_changed: bool,
    pub error: Option<String>,
    pub selected_outcome: Option<usize>,
}

impl Default for RunnerState {
    fn default() -> Self {
        Self {
            open: false,
            collection_id: None,
            selected: HashSet::new(),
            environment_id: None,
            environment_chosen: false,
            iterations: String::new(),
            data_path: None,
            data_rows: Vec::new(),
            data_error: None,
            tags: String::new(),
            exclude_tags: String::new(),
            parallel: false,
            concurrency: "4".to_owned(),
            phase: RunnerPhase::Idle,
            generation: 0,
            jobs: crate::jobs::JobManager::default(),
            control: None,
            receiver: None,
            started_at: None,
            planned_total: 0,
            outcomes: Vec::new(),
            report: None,
            cancelled: false,
            env_changed: false,
            error: None,
            selected_outcome: None,
        }
    }
}

impl RunnerState {
    pub fn is_active(&self) -> bool {
        self.phase.is_active()
    }

    /// Asks an active run to stop. The dialog stays in `Stopping` until the
    /// background task reports back, so partial results and env changes land.
    pub fn cancel(&mut self) {
        if !self.is_active() {
            return;
        }
        if let Some(control) = &self.control {
            control.cancel();
        }
        self.cancelled = true;
        self.phase = RunnerPhase::Stopping;
    }

    /// Starts generation `generation` with a fresh result list.
    pub fn begin_run(
        &mut self,
        control: Arc<RunControl>,
        receiver: RunnerReceiver,
        planned_total: usize,
    ) {
        self.generation = self.generation.wrapping_add(1);
        let _ = self.jobs.start(crate::jobs::JobKind::Runner);
        self.phase = RunnerPhase::Running;
        self.control = Some(control);
        self.receiver = Some(receiver);
        self.started_at = Some(Instant::now());
        self.planned_total = planned_total;
        self.outcomes.clear();
        self.report = None;
        self.cancelled = false;
        self.env_changed = false;
        self.error = None;
        self.selected_outcome = None;
    }
}
