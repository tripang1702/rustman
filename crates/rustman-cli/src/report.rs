use std::io::{self, Write};

use rustman_core::runner::{RequestOutcome, RunReport, report_json};
use rustman_core::secrets::mask_secrets;
use rustman_core::text::human_size;

/// `STATUS  TIME  SIZE  METHOD NAME`, the error after it if any, then a line
/// per failed test. Secret variable values are masked.
pub(crate) fn line(
    out: &mut impl Write,
    outcome: &RequestOutcome,
    secrets: &[String],
) -> io::Result<()> {
    let name = mask_secrets(&outcome.name, secrets);
    if outcome.skipped {
        let reason = outcome.skip_reason.map_or("SSE", |r| r.label());
        return writeln!(
            out,
            "{:<6} {:>8}  {:>9}  {} {}  skipped ({reason})",
            "SKIP", "-", "-", outcome.method, name
        );
    }
    let (status, time, size) = if outcome.status == 0 {
        ("ERR".to_owned(), "-".to_owned(), "-".to_owned())
    } else {
        (
            outcome.status.to_string(),
            format!("{} ms", outcome.duration_ms),
            human_size(outcome.size),
        )
    };
    write!(
        out,
        "{status:<6} {time:>8}  {size:>9}  {} {name}",
        outcome.method
    )?;
    match &outcome.error {
        Some(error) => writeln!(out, "  {}", mask_secrets(error, secrets))?,
        None => writeln!(out)?,
    }
    for test in outcome.tests.iter().filter(|t| !t.passed) {
        writeln!(
            out,
            "{:>29}failed: {}",
            "",
            mask_secrets(&test.name, secrets)
        )?;
    }
    Ok(())
}

pub(crate) fn summary(out: &mut impl Write, report: &RunReport) -> io::Result<()> {
    let failed = report.failed();
    let skipped = report.skipped();
    let total = report.total();
    let noun = if total == 1 { "request" } else { "requests" };
    if skipped == 0 {
        writeln!(out, "\n{total} {noun}, {failed} failed")
    } else {
        writeln!(out, "\n{total} {noun}, {skipped} skipped, {failed} failed")
    }
}

pub(crate) fn json(out: &mut impl Write, report: &RunReport) -> io::Result<()> {
    writeln!(out, "{}", report_json(report))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use rustman_core::domain::collection::SavedRequest;
    use rustman_core::domain::response::HttpResponse;
    use rustman_core::run::Run;
    use rustman_core::script::{ScriptsOutcome, TestResult};

    use super::*;

    fn outcome(status: u16, error: Option<&str>, tests: &[(&str, bool)]) -> RequestOutcome {
        let request = SavedRequest::new_in("c".into(), "List items".into()).into();
        let run = Run {
            request,
            url: "https://x.io/items".into(),
            pre_request: ScriptsOutcome::default(),
            response: Some(HttpResponse {
                status,
                duration_ms: 12,
                body_size: 1536,
                error: error.map(Into::into),
                ..HttpResponse::default()
            }),
            tests: ScriptsOutcome {
                tests: tests
                    .iter()
                    .map(|(name, passed)| TestResult {
                        name: (*name).to_owned(),
                        passed: *passed,
                    })
                    .collect(),
                ..ScriptsOutcome::default()
            },
            skipped: None,
        };
        RequestOutcome::from_run(1, BTreeMap::new(), run)
    }

    fn report(outcomes: Vec<RequestOutcome>) -> RunReport {
        RunReport {
            iterations: vec![rustman_core::runner::IterationReport {
                iteration: 1,
                data: BTreeMap::new(),
                outcomes,
            }],
            ..RunReport::default()
        }
    }

    fn printed(write: impl Fn(&mut Vec<u8>) -> io::Result<()>) -> String {
        let mut out = Vec::new();
        write(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_line_shows_status_time_size_name_and_failed_tests() {
        assert_eq!(
            printed(|out| line(out, &outcome(200, None, &[]), &[])),
            "200       12 ms     1.5 KB  GET List items\n"
        );
        assert_eq!(
            printed(|out| line(
                out,
                &outcome(0, Some("Connection failed: refused"), &[]),
                &[]
            )),
            "ERR           -          -  GET List items  Connection failed: refused\n"
        );
        assert_eq!(
            printed(|out| line(
                out,
                &outcome(200, None, &[("ok", true), ("has id", false)]),
                &[]
            )),
            "200       12 ms     1.5 KB  GET List items\n                             failed: has id\n"
        );
    }

    #[test]
    fn lines_mask_secret_values() {
        let secret = vec!["s3cret".to_owned()];
        assert_eq!(
            printed(|out| line(
                out,
                &outcome(0, Some("failed with s3cret"), &[("saw s3cret", false)]),
                &secret
            )),
            "ERR           -          -  GET List items  failed with ****\n                             failed: saw ****\n"
        );
    }

    #[test]
    fn failures_are_errors_statuses_from_400_and_failed_tests() {
        let report = report(vec![
            outcome(200, None, &[("ok", true)]),
            outcome(399, None, &[]),
            outcome(400, None, &[]),
            outcome(0, Some("x"), &[]),
            outcome(200, None, &[("no", false)]),
        ]);
        assert_eq!(report.failed(), 3);
        assert_eq!(
            printed(|out| summary(out, &report)),
            "\n5 requests, 3 failed\n"
        );
    }

    #[test]
    fn skipped_requests_print_skip_lines_and_do_not_fail_the_run() {
        let mut skipped_outcome = outcome(0, None, &[]);
        skipped_outcome.skipped = true;
        skipped_outcome.passed = true;
        let report = report(vec![skipped_outcome, outcome(200, None, &[])]);
        assert_eq!(report.failed(), 0);
        assert_eq!(report.skipped(), 1);
        assert_eq!(
            printed(|out| line(out, report.outcomes().next().unwrap(), &[])),
            "SKIP          -          -  GET List items  skipped (SSE)\n"
        );
        assert_eq!(
            printed(|out| summary(out, &report)),
            "\n2 requests, 1 skipped, 0 failed\n"
        );
        let json = printed(|out| json(out, &report));
        let report: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            (report["total"].as_u64(), report["skipped"].as_u64()),
            (Some(2), Some(1))
        );
        assert_eq!(report["requests"][0]["skipped"], true);
        assert!(report["requests"][1].get("skipped").is_none());
    }
}
