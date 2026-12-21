use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

pub(crate) const USAGE: &str = "\
Usage: rustman-cli run <SOURCE> [OPTIONS]
       rustman-cli docs <SOURCE> --out <FILE> [--title <TITLE>] [--data-dir <DIR>]

Sends every request in a collection, in the order the app lists them, and
prints one line per request. Or writes standalone HTML documentation for a
collection.

SOURCE is a collection file (Rustman, Postman, Bruno, OpenAPI/Swagger,
OpenCollection, HAR, Insomnia, HTTPie or WSDL), a Bruno project directory,
or the name or id of a collection saved in the app.

Run options:
  --request <NAME>          Send only the requests with this name or id
  --env <NAME>              Expand {{variables}} from this saved environment (name or id)
  --var <KEY=VALUE>         Set a variable, over --env; repeatable
  --csv-file-path <FILE>    Iterate rows of a CSV file as iteration variables
  --json-file-path <FILE>   Iterate objects of a JSON array
  --iteration-count <N>     Run the collection N times (data rows cycle if N > rows)
  --parallel                Run iterations concurrently
  --concurrency <N>         Max concurrent iterations (implies --parallel) [default: 4]
  --tags <A,B>              Only requests with one of these tags
  --exclude-tags <A,B>      Skip requests with any of these tags
  --reporter-json <FILE>    Write a JSON report to FILE
  --reporter-junit <FILE>   Write a JUnit XML report to FILE
  --reporter-html <FILE>    Write a self-contained HTML report to FILE
  --timeout <MS>            Timeout per request, in milliseconds [default: 30000]
  --insecure                Accept invalid TLS certificates
  --no-scripts              Don't run pre-request and test scripts
  --json                    Print the results as JSON
  --data-dir <DIR>          Where the app keeps its data [default: the app's]
  -h, --help                Print this help
  -V, --version             Print the version

Docs options:
  --out <FILE>              Write the HTML documentation to FILE (required)
  --title <TITLE>           Page title [default: the collection's name]
  --data-dir <DIR>          Where the app keeps its data [default: the app's]

Variables that scripts set carry over to the requests after them. Data rows
become runtime variables for an iteration (--var wins over a data row); a
data file with no --iteration-count runs one iteration per row. Requests
that ask for an event stream (Accept: text/event-stream) are skipped, since
a stream has no end to wait for. A collection's proxy setting applies to its
requests; a collection saved in the app inherits the app's global proxy,
while a collection file starts from the environment proxy (System). PAC
scripts are not supported. A request fails when no response came back,
its status is 400 or more, or a test failed. Exit status: 0 when no request
failed, 1 when one did, 2 when nothing could be run.";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Run(Box<RunOptions>),
    Docs(Box<DocsOptions>),
    Help,
    Version,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DocsOptions {
    pub(crate) source: String,
    pub(crate) out: PathBuf,
    pub(crate) title: Option<String>,
    pub(crate) data_dir: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RunOptions {
    pub(crate) source: String,
    pub(crate) request: Option<String>,
    pub(crate) env: Option<String>,
    pub(crate) vars: Vec<(String, String)>,
    pub(crate) timeout: Duration,
    pub(crate) insecure: bool,
    pub(crate) scripts: bool,
    pub(crate) json: bool,
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) csv_file_path: Option<PathBuf>,
    pub(crate) json_file_path: Option<PathBuf>,
    pub(crate) iteration_count: Option<usize>,
    pub(crate) parallel: bool,
    pub(crate) concurrency: Option<usize>,
    pub(crate) tags: Vec<String>,
    pub(crate) exclude_tags: Vec<String>,
    pub(crate) reporter_json: Option<PathBuf>,
    pub(crate) reporter_junit: Option<PathBuf>,
    pub(crate) reporter_html: Option<PathBuf>,
}

/// The arguments as text, or an error naming the first that isn't UTF-8.
pub(crate) fn utf8(args: impl IntoIterator<Item = OsString>) -> Result<Vec<String>, String> {
    args.into_iter()
        .map(|arg| {
            arg.into_string()
                .map_err(|arg| format!("argument '{}' is not valid UTF-8", arg.to_string_lossy()))
        })
        .collect()
}

pub(crate) fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut args = args.into_iter();
    match args.next().as_deref() {
        Some("run") => parse_run(args).map(Box::new).map(Command::Run),
        Some("docs") => parse_docs(args).map(Box::new).map(Command::Docs),
        Some("-h" | "--help" | "help") => Ok(Command::Help),
        Some("-V" | "--version") => Ok(Command::Version),
        Some(other) => Err(format!("unknown command '{other}'")),
        None => Err("missing command".to_owned()),
    }
}

fn parse_run(mut args: impl Iterator<Item = String>) -> Result<RunOptions, String> {
    let mut source = None;
    let mut options = RunOptions {
        source: String::new(),
        request: None,
        env: None,
        vars: Vec::new(),
        timeout: Duration::from_secs(30),
        insecure: false,
        scripts: true,
        json: false,
        data_dir: None,
        csv_file_path: None,
        json_file_path: None,
        iteration_count: None,
        parallel: false,
        concurrency: None,
        tags: Vec::new(),
        exclude_tags: Vec::new(),
        reporter_json: None,
        reporter_junit: None,
        reporter_html: None,
    };
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_owned(), Some(value.to_owned()))
            }
            _ => (arg, None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--request" => options.request = Some(value()?),
            "--env" => options.env = Some(value()?),
            "--var" => {
                let var = value()?;
                let (key, value) = var
                    .split_once('=')
                    .ok_or_else(|| format!("--var takes KEY=VALUE, not '{var}'"))?;
                options.vars.push((key.to_owned(), value.to_owned()));
            }
            "--timeout" => {
                let ms = value()?;
                let ms: u64 = ms
                    .parse()
                    .map_err(|_| format!("--timeout takes milliseconds, not '{ms}'"))?;
                options.timeout = Duration::from_millis(ms);
            }
            "--data-dir" => options.data_dir = Some(PathBuf::from(value()?)),
            "--csv-file-path" => options.csv_file_path = Some(PathBuf::from(value()?)),
            "--json-file-path" => options.json_file_path = Some(PathBuf::from(value()?)),
            "--iteration-count" => {
                options.iteration_count = Some(positive_number("--iteration-count", &value()?)?);
            }
            "--parallel" => options.parallel = true,
            "--concurrency" => {
                options.concurrency = Some(positive_number("--concurrency", &value()?)?);
            }
            "--tags" => options
                .tags
                .extend(rustman_core::runner::parse_tag_list(&value()?)),
            "--exclude-tags" => options
                .exclude_tags
                .extend(rustman_core::runner::parse_tag_list(&value()?)),
            "--reporter-json" => options.reporter_json = Some(PathBuf::from(value()?)),
            "--reporter-junit" => options.reporter_junit = Some(PathBuf::from(value()?)),
            "--reporter-html" => options.reporter_html = Some(PathBuf::from(value()?)),
            "--insecure" => options.insecure = true,
            "--no-scripts" => options.scripts = false,
            "--json" => options.json = true,
            flag if flag.starts_with('-') => return Err(format!("unknown option '{flag}'")),
            _ if source.is_none() => source = Some(flag),
            extra => return Err(format!("unexpected argument '{extra}'")),
        }
    }
    options.source = source.ok_or("missing SOURCE")?;
    if options.csv_file_path.is_some() && options.json_file_path.is_some() {
        return Err("--csv-file-path and --json-file-path cannot be used together".to_owned());
    }
    Ok(options)
}

fn parse_docs(mut args: impl Iterator<Item = String>) -> Result<DocsOptions, String> {
    let mut source = None;
    let mut out = None;
    let mut title = None;
    let mut data_dir = None;
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_owned(), Some(value.to_owned()))
            }
            _ => (arg, None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--out" => out = Some(PathBuf::from(value()?)),
            "--title" => title = Some(value()?),
            "--data-dir" => data_dir = Some(PathBuf::from(value()?)),
            flag if flag.starts_with('-') => return Err(format!("unknown option '{flag}'")),
            _ if source.is_none() => source = Some(flag),
            extra => return Err(format!("unexpected argument '{extra}'")),
        }
    }
    Ok(DocsOptions {
        source: source.ok_or("missing SOURCE")?,
        out: out.ok_or("missing --out <FILE>")?,
        title,
        data_dir,
    })
}

fn positive_number(flag: &str, value: &str) -> Result<usize, String> {
    let number: usize = value
        .parse()
        .map_err(|_| format!("{flag} takes a positive whole number, not '{value}'"))?;
    if number == 0 {
        return Err(format!("{flag} takes a positive whole number, not '0'"));
    }
    Ok(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<RunOptions, String> {
        let args = std::iter::once("run")
            .chain(args.iter().copied())
            .map(str::to_owned);
        match parse(args)? {
            Command::Run(options) => Ok(*options),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn every_option_is_read_in_either_spelling() {
        let options = run(&[
            "api.json",
            "--env",
            "Staging",
            "--var=host=x.io",
            "--var",
            "token=a=b",
            "--timeout=1500",
            "--request",
            "List",
            "--insecure",
            "--no-scripts",
            "--json",
            "--data-dir",
            "/tmp/rm",
        ])
        .unwrap();
        assert_eq!(options.source, "api.json");
        assert_eq!(options.env.as_deref(), Some("Staging"));
        assert_eq!(
            options.vars,
            [
                ("host".into(), "x.io".into()),
                ("token".into(), "a=b".into())
            ]
        );
        assert_eq!(options.timeout, Duration::from_millis(1500));
        assert_eq!(options.request.as_deref(), Some("List"));
        assert!(options.insecure && options.json && !options.scripts);
        assert_eq!(options.data_dir, Some(PathBuf::from("/tmp/rm")));
    }

    #[test]
    fn runner_options_parse() {
        let options = run(&[
            "api.json",
            "--csv-file-path",
            "rows.csv",
            "--iteration-count",
            "3",
            "--concurrency=2",
            "--tags",
            "smoke,fast",
            "--tags=nightly",
            "--exclude-tags",
            "slow",
            "--reporter-json",
            "out.json",
            "--reporter-junit=out.xml",
            "--reporter-html",
            "out.html",
        ])
        .unwrap();
        assert_eq!(options.csv_file_path, Some(PathBuf::from("rows.csv")));
        assert_eq!(options.iteration_count, Some(3));
        assert_eq!(options.concurrency, Some(2));
        assert!(!options.parallel);
        assert_eq!(options.tags, ["smoke", "fast", "nightly"]);
        assert_eq!(options.exclude_tags, ["slow"]);
        assert_eq!(options.reporter_json, Some(PathBuf::from("out.json")));
        assert_eq!(options.reporter_junit, Some(PathBuf::from("out.xml")));
        assert_eq!(options.reporter_html, Some(PathBuf::from("out.html")));
        let options = run(&["api.json", "--json-file-path", "rows.json", "--parallel"]).unwrap();
        assert!(options.parallel);
        assert_eq!(options.json_file_path, Some(PathBuf::from("rows.json")));
    }

    #[test]
    fn runner_option_mistakes_are_named() {
        assert_eq!(
            run(&[
                "a",
                "--csv-file-path",
                "a.csv",
                "--json-file-path",
                "a.json"
            ])
            .unwrap_err(),
            "--csv-file-path and --json-file-path cannot be used together"
        );
        assert_eq!(
            run(&["a", "--iteration-count", "0"]).unwrap_err(),
            "--iteration-count takes a positive whole number, not '0'"
        );
        assert_eq!(
            run(&["a", "--concurrency", "x"]).unwrap_err(),
            "--concurrency takes a positive whole number, not 'x'"
        );
    }

    #[test]
    fn docs_options_parse_in_either_spelling() {
        let parsed = parse(
            [
                "docs",
                "Shop",
                "--out",
                "shop.html",
                "--title=Shop API",
                "--data-dir",
                "/tmp/rm",
            ]
            .map(str::to_owned),
        )
        .unwrap();
        let Command::Docs(options) = parsed else {
            panic!("expected docs command")
        };
        assert_eq!(options.source, "Shop");
        assert_eq!(options.out, PathBuf::from("shop.html"));
        assert_eq!(options.title.as_deref(), Some("Shop API"));
        assert_eq!(options.data_dir, Some(PathBuf::from("/tmp/rm")));
        let minimal = parse(["docs", "shop.json", "--out=docs.html"].map(str::to_owned)).unwrap();
        assert!(matches!(
            minimal,
            Command::Docs(options)
                if options.out.as_os_str() == "docs.html" && options.title.is_none()
        ));
        assert_eq!(
            parse(["docs", "shop.json"].map(str::to_owned)).unwrap_err(),
            "missing --out <FILE>"
        );
        assert_eq!(
            parse(["docs", "--out", "x.html"].map(str::to_owned)).unwrap_err(),
            "missing SOURCE"
        );
        assert_eq!(
            parse(["docs", "shop.json", "--out", "x.html", "--env", "Staging"].map(str::to_owned))
                .unwrap_err(),
            "unknown option '--env'"
        );
        assert_eq!(
            parse(["docs", "a.json", "b.json", "--out", "x.html"].map(str::to_owned)).unwrap_err(),
            "unexpected argument 'b.json'"
        );
    }

    #[test]
    fn mistakes_are_named() {
        assert_eq!(run(&[]).unwrap_err(), "missing SOURCE");
        assert_eq!(run(&["a", "b"]).unwrap_err(), "unexpected argument 'b'");
        assert_eq!(
            run(&["a", "--nope"]).unwrap_err(),
            "unknown option '--nope'"
        );
        assert_eq!(run(&["a", "--env"]).unwrap_err(), "--env needs a value");
        assert_eq!(
            run(&["a", "--var", "x"]).unwrap_err(),
            "--var takes KEY=VALUE, not 'x'"
        );
        assert_eq!(
            run(&["a", "--timeout", "soon"]).unwrap_err(),
            "--timeout takes milliseconds, not 'soon'"
        );
        assert_eq!(parse(Vec::new()).unwrap_err(), "missing command");
        assert_eq!(parse(["--help".to_owned()]).unwrap(), Command::Help);
    }
}
