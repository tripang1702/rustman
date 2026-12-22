//! `rustman-cli`: sends the requests of a Rustman collection from the
//! command line, for scripts and CI.

mod args;
mod report;
mod source;

use std::io::{self, Write};
use std::process::ExitCode;

use std::path::Path;

use rustman_core::domain::collection::SavedRequest;
use rustman_core::domain::group::ImportedCollection;
use rustman_core::run::{Runner, SendOptions};
use rustman_core::runner::{
    RunControl, RunPlan, parse_csv, parse_json_rows, report_html, report_json, report_junit,
    run_collection,
};
use rustman_core::script::{Effect, ScriptError, ScriptHost, ScriptInput};
use rustman_http::{ClientPool, ReqwestTransport, TlsOptions};
use rustman_script::Engine;

use crate::args::{Command, DocsOptions, RunOptions, USAGE};

fn main() -> ExitCode {
    if log::set_logger(&StderrLog).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    match args::utf8(std::env::args_os().skip(1)).and_then(args::parse) {
        Ok(Command::Run(options)) => match run(&options) {
            Ok(0) => ExitCode::SUCCESS,
            Ok(_) => ExitCode::FAILURE,
            Err(e) => {
                eprintln!("rustman-cli: {e}");
                ExitCode::from(2)
            }
        },
        Ok(Command::Docs(options)) => match docs(&options) {
            Ok(()) => {
                println!("Wrote {}", options.out.display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("rustman-cli: {e}");
                ExitCode::from(2)
            }
        },
        Ok(Command::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Command::Version) => {
            println!("rustman-cli {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rustman-cli: {e}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// The library crates' warnings, such as a saved request that couldn't be
/// read, on stderr.
struct StderrLog;

impl log::Log for StderrLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Warn && metadata.target().starts_with("rustman")
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("rustman-cli: {}", record.args());
        }
    }

    fn flush(&self) {}
}

/// The scripting engine, or nothing with `--no-scripts`.
struct Scripting {
    enabled: bool,
}

impl ScriptHost for Scripting {
    fn run(&self, source: &str, input: ScriptInput) -> Result<Vec<Effect>, ScriptError> {
        if self.enabled {
            Engine.run(source, input)
        } else {
            Ok(Vec::new())
        }
    }
}

/// Default number of iterations run at once with `--parallel`.
const DEFAULT_CONCURRENCY: usize = 4;

/// Sends the requests in order, reporting each as it finishes, and returns
/// how many failed.
fn run(options: &RunOptions) -> Result<usize, String> {
    let loaded = source::load(options)?;
    let requests: Vec<SavedRequest> = loaded
        .collections
        .iter()
        .flat_map(ImportedCollection::all_requests)
        .filter(|r| {
            options
                .request
                .as_ref()
                .is_none_or(|wanted| r.id == *wanted || r.name == *wanted)
        })
        .cloned()
        .collect();
    if requests.is_empty() {
        return Err(match &options.request {
            Some(wanted) => format!("no request is called '{wanted}'"),
            None => "the collection has no requests".to_owned(),
        });
    }

    let data = load_data(options)?;
    let global_insecure = options.insecure || loaded.global_accept_invalid_certs;
    let concurrency = match (options.concurrency, options.parallel) {
        (Some(count), _) => count,
        (None, true) => DEFAULT_CONCURRENCY,
        (None, false) => 1,
    };
    let plan = RunPlan {
        collections: loaded.collections,
        requests,
        global_scripts: loaded.global,
        global_variables: loaded.global_variables,
        dotenv: loaded.dotenv,
        all_environments: loaded.all_envs,
        runtime: loaded.runtime,
        iteration_count: options.iteration_count,
        data,
        concurrency,
        tags: options.tags.clone(),
        exclude_tags: options.exclude_tags.clone(),
        global_proxy: loaded.global_proxy,
    };
    if (!options.tags.is_empty() || !options.exclude_tags.is_empty())
        && plan.selected_requests().is_empty()
    {
        return Err("no requests match the tag filters".to_owned());
    }

    let pool = client_pool(&plan, global_insecure)?;
    let base = SendOptions {
        timeout: options.timeout,
        ..SendOptions::default()
    };
    let runner = Runner::new(ReqwestTransport::pooled(pool), base);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the async runtime: {e}"))?;

    let host = Scripting {
        enabled: options.scripts,
    };
    let (mut env, control) = (loaded.env, RunControl::new());
    let secrets = rustman_core::runner::secret_values_for(&plan, Some(&env));
    let output_error = |e: io::Error| format!("cannot write the results: {e}");
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut progress_error: Option<io::Error> = None;
    let report = runtime.block_on(run_collection(
        &runner,
        &host,
        &plan,
        Some(&mut env),
        &control,
        |outcome| {
            if !options.json
                && progress_error.is_none()
                && let Err(error) = report::line(&mut out, outcome, &secrets)
            {
                progress_error = Some(error);
            }
        },
    ));
    if let Some(error) = progress_error {
        return Err(output_error(error));
    }
    if options.json {
        report::json(&mut out, &report).map_err(output_error)?;
    } else {
        report::summary(&mut out, &report).map_err(output_error)?;
    }
    out.flush().map_err(output_error)?;

    if let Some(path) = &options.reporter_json {
        write_report(path, &format!("{}\n", report_json(&report)))?;
    }
    if let Some(path) = &options.reporter_junit {
        write_report(path, &report_junit(&report))?;
    }
    if let Some(path) = &options.reporter_html {
        write_report(path, &report_html(&report))?;
    }
    Ok(report.failed())
}

/// Builds the client pool and validates every proxy a request will use up
/// front, so a bad configuration fails the run clearly instead of failing
/// each request.
fn client_pool(plan: &RunPlan, insecure: bool) -> Result<ClientPool, String> {
    let pool = ClientPool::new(TlsOptions {
        accept_invalid_certs: insecure,
        ..TlsOptions::default()
    });
    let mut validated = Vec::new();
    for saved in plan.selected_requests() {
        let Some(collection) = plan
            .collections
            .iter()
            .find(|c| c.collection.id == saved.collection_id)
        else {
            continue;
        };
        let settings = collection.collection.settings_or_default();
        let proxy = settings.proxy.resolve(&plan.global_proxy);
        let accept_invalid_certs = saved.accept_invalid_certs.or(settings.accept_invalid_certs);
        let key = (proxy.clone(), accept_invalid_certs);
        if !validated.contains(&key) {
            pool.client_for_with(&proxy, accept_invalid_certs)?;
            validated.push(key);
        }
    }
    Ok(pool)
}

/// Writes standalone HTML documentation for a collection file or a saved
/// collection. The title defaults to the collection's name when there is
/// exactly one collection.
fn docs(options: &DocsOptions) -> Result<(), String> {
    let loaded = source::load_docs(&options.source, options.data_dir.as_deref())?;
    let title = options
        .title
        .clone()
        .unwrap_or_else(|| match loaded.collections.as_slice() {
            [collection] => collection.collection.name.clone(),
            _ => String::new(),
        });
    let html = rustman_formats::docs::generate_docs(
        &loaded.collections,
        &rustman_formats::docs::DocsOptions {
            title,
            environments: loaded.environments,
        },
    );
    write_report(&options.out, &html)
}

fn load_data(options: &RunOptions) -> Result<Vec<rustman_core::runner::DataRow>, String> {
    if let Some(path) = &options.csv_file_path {
        let text = read_data_file(path)?;
        let rows = parse_csv(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if rows.is_empty() {
            return Err(format!("{} has no data rows", path.display()));
        }
        return Ok(rows);
    }
    if let Some(path) = &options.json_file_path {
        let text = read_data_file(path)?;
        let rows = parse_json_rows(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if rows.is_empty() {
            return Err(format!("{} has no data rows", path.display()));
        }
        return Ok(rows);
    }
    Ok(Vec::new())
}

fn read_data_file(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

fn write_report(path: &Path, contents: &str) -> Result<(), String> {
    std::fs::write(path, contents).map_err(|e| format!("cannot write {}: {e}", path.display()))
}
