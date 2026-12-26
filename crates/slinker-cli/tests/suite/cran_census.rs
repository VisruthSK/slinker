use crate::common::{discover_r_home, on_analysis_stack, r_string, run_r_output, session_options};
use serde_json::{Value, json};
use slinker_core::verify::{Report, Verdict, VerifyError, check_original, verify};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const SAMPLE: &[Sampled] = &[
    cran("RFormatter", Reason::Links),
    cran("rebus.numbers", Reason::Links),
    cran("CTTvis", Reason::Links),
    cran("covequal", Reason::Links),
    cran("transformer", Reason::Links),
    cran("islandcodes", Reason::Links),
    cran("rslurm", Reason::Blocks),
    cran("represtools", Reason::Blocks),
    cran("numDeriv", Reason::FewBlockers),
    cran("labeling", Reason::FewBlockers),
    cran("DBI", Reason::FewBlockers),
    cran("whisker", Reason::FewBlockers),
    cran("betaDelta", Reason::Uses("numDeriv")),
    cran("chandwich", Reason::Uses("numDeriv")),
    cran("kinematics", Reason::Uses("numDeriv")),
    cran("arkdb", Reason::Uses("DBI")),
    cran("gpkg", Reason::Uses("DBI")),
    cran("qryflow", Reason::Uses("DBI")),
    cran("config", Reason::Popular),
    cran("forcats", Reason::Popular),
    cran("here", Reason::Popular),
    cran("hms", Reason::Popular),
    cran("janitor", Reason::Popular),
    cran("scales", Reason::Popular),
    cran("snakecase", Reason::Popular),
    cran("stringr", Reason::Popular),
    Sampled {
        package: "failingcontrol",
        reason: Reason::FailingControl,
    },
];
const PASSED: &str = "passed";
const WORKERS: usize = 2;
const SCRIPT_TIME_LIMIT: Duration = Duration::from_mins(10);

struct Sampled {
    package: &'static str,
    reason: Reason,
}

const fn cran(package: &'static str, reason: Reason) -> Sampled {
    Sampled { package, reason }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Reason {
    Links,
    Blocks,
    FewBlockers,
    Uses(&'static str),
    Popular,
    FailingControl,
}

impl Reason {
    fn describe(self) -> String {
        match self {
            Self::Links => "known to link".into(),
            Self::Blocks => "known to block".into(),
            Self::FewBlockers => "few or no known blockers".into(),
            Self::Uses(package) => format!("small and needs {package}"),
            Self::Popular => "widely used".into(),
            Self::FailingControl => "authored control, not on CRAN".into(),
        }
    }
}

#[derive(Clone, Copy)]
enum Outcome {
    Same,
    Different,
    Blocked,
    BuildFailed,
    InstallFailed,
    BaselineFailed,
    BaselineUnstable,
    NoTests,
    NothingRemoved,
    NotComparable,
    TimedOut,
    NotProvisioned,
    Incomplete,
}

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Different => "different",
            Self::Blocked => "blocked",
            Self::BuildFailed => "build failed",
            Self::InstallFailed => "install failed",
            Self::BaselineFailed => "baseline failed",
            Self::BaselineUnstable => "baseline unstable",
            Self::NoTests => "no tests",
            Self::NothingRemoved => "nothing removed",
            Self::NotComparable => "not comparable",
            Self::TimedOut => "timed out",
            Self::NotProvisioned => "not provisioned",
            Self::Incomplete => "incomplete",
        }
    }

    fn of(report: &Report) -> Self {
        match report.verdict() {
            Verdict::Same => Self::Same,
            Verdict::Different => Self::Different,
        }
    }

    fn of_failure(error: &VerifyError) -> Self {
        if error.blockers().is_some() {
            return Self::Blocked;
        }
        match error {
            VerifyError::Session(_) => Self::BuildFailed,
            VerifyError::Install { .. } => Self::InstallFailed,
            VerifyError::OriginalFails { .. } => Self::BaselineFailed,
            VerifyError::Unstable { .. } => Self::BaselineUnstable,
            VerifyError::NoTests(_) => Self::NoTests,
            VerifyError::NothingRemoved => Self::NothingRemoved,
            VerifyError::RunnerNeedsRemoved(_) | VerifyError::InvalidRun { .. } => {
                Self::NotComparable
            }
            VerifyError::TimedOut { .. } => Self::TimedOut,
            VerifyError::Library(_) | VerifyError::Runner(_) | VerifyError::Io(_) => {
                Self::Incomplete
            }
        }
    }
}

struct Provisioned {
    source: PathBuf,
    library: PathBuf,
    identity: Value,
}

fn provision(sampled: &Sampled, work: &Path) -> Result<Provisioned, String> {
    let source = work.join("source").join(sampled.package);
    let library = work.join("library");
    let identity = work.join("identity.json");
    fs::create_dir_all(&library).expect("library");
    fs::create_dir_all(source.parent().expect("source directory")).expect("source directory");
    if sampled.reason == Reason::FailingControl {
        write_failing_control(&source);
    }
    let output = run_r_output(
        &discover_r_home(),
        &library,
        &format!(
            r#"
            snapshot <- Sys.getenv("SLINKER_CENSUS_SNAPSHOT")
            distribution <- Sys.getenv("SLINKER_CENSUS_DISTRIBUTION")
            server <- "https://packagemanager.posit.co/cran"
            sources <- file.path(server, snapshot)
            options(
              warn = 1,
              repos = c(CRAN = file.path(server, "__linux__", distribution, snapshot)),
              HTTPUserAgent = sprintf("R/%s R (%s)", getRversion(), paste(getRversion(), R.version$platform, R.version$arch, R.version$os))
            )
            package <- {package}
            source <- {source}
            library <- {library}
            db <- available.packages()
            digest <- NULL
            if (!dir.exists(source)) {{
              archive <- download.packages(package, tempdir(), repos = sources, type = "source")[1, 2]
              digest <- unname(tools::sha256sum(archive))
              untar(archive, exdir = dirname(source))
            }}
            description <- read.dcf(file.path(source, "DESCRIPTION"))
            base <- c("R", "", rownames(installed.packages(.Library, priority = "base")))
            named <- function(fields) {{
              relations <- description[, intersect(fields, colnames(description))]
              setdiff(trimws(sub("\\(.*", "", unlist(strsplit(relations, ",")))), base)
            }}
            required <- named(c("Depends", "Imports", "LinkingTo"))
            wanted <- union(required, c(named("Suggests"), "testthat"))
            install.packages(intersect(wanted, rownames(db)), lib = library)
            installed <- installed.packages(library, noCache = TRUE)
            present <- c(rownames(installed), rownames(installed.packages(.Library)))
            absent <- setdiff(required, present)
            if (length(absent)) stop("could not install: ", toString(absent))
            text <- function(value) encodeString(value, quote = "\"")
            writeLines(sprintf(
              "{{\"version\": %s, \"sha256\": %s, \"suggests_missing\": [%s], \"dependencies\": {{%s}}}}",
              text(description[, "Version"]),
              if (is.null(digest)) "null" else text(digest),
              toString(text(setdiff(wanted, present))),
              toString(sprintf("%s: %s", text(rownames(installed)), text(installed[, "Version"])))
            ), {identity})
            "#,
            package = r_string(sampled.package),
            source = r_string(&source),
            library = r_string(&library),
            identity = r_string(&identity),
        ),
    );
    if !output.status.success() {
        let log = String::from_utf8_lossy(&output.stderr);
        let lines: Vec<_> = log.lines().collect();
        return Err(lines[lines.len().saturating_sub(30)..].join("\n"));
    }
    let identity = fs::read_to_string(&identity).map_err(|error| error.to_string())?;
    Ok(Provisioned {
        source,
        library,
        identity: serde_json::from_str(&identity).map_err(|error| error.to_string())?,
    })
}

fn write_failing_control(source: &Path) {
    for (path, contents) in [
        (
            "DESCRIPTION",
            "Package: failingcontrol\nVersion: 1.0.0\nTitle: Fails Its Own Tests\nDescription: Fails its own tests.\nLicense: GPL-3\nImports: formatR\n",
        ),
        ("NAMESPACE", "export(tidy)\n"),
        (
            "R/tidy.R",
            "tidy <- function(text) formatR::tidy_source(text = text, output = FALSE)$text.tidy\n",
        ),
        (
            "tests/fails.R",
            "library(failingcontrol)\nstop('always fails')\n",
        ),
    ] {
        let path = source.join(path);
        fs::create_dir_all(path.parent().expect("package directory")).expect("package directory");
        fs::write(path, contents).expect("control package");
    }
}

fn observe(sampled: &Sampled) -> Value {
    let work = tempfile::tempdir().expect("work directory");
    let started = Instant::now();
    let provisioned = match provision(sampled, work.path()) {
        Ok(provisioned) => provisioned,
        Err(log) => return record(sampled, Outcome::NotProvisioned, json!({ "message": log })),
    };
    let provisioning = started.elapsed().as_secs();
    let options = session_options(vec![provisioned.library]);
    let started = Instant::now();
    let result = on_analysis_stack(|| {
        verify(
            &provisioned.source,
            &options,
            discover_r_home(),
            SCRIPT_TIME_LIMIT,
        )
    });
    let mut details = json!({
        "identity": provisioned.identity,
        "seconds": { "provision": provisioning, "verify": started.elapsed().as_secs() },
    });
    let outcome = match &result {
        Ok(report) => {
            details["report"] = serde_json::to_value(report).expect("report");
            Outcome::of(report)
        }
        Err(stopped) => {
            let error = &stopped.error;
            details["message"] = causes(error).into();
            if let Some(record) = &stopped.record {
                details["report"] = serde_json::to_value(record).expect("report");
            }
            if let Some(blocked) = error.blockers() {
                details["blockers"] = serde_json::to_value(blocked.groups()).expect("blockers");
            }
            Outcome::of_failure(error)
        }
    };
    details["baseline"] = match outcome {
        Outcome::Same | Outcome::Different => PASSED.into(),
        Outcome::BaselineFailed | Outcome::BaselineUnstable | Outcome::NoTests => {
            outcome.name().into()
        }
        _ => {
            let baseline = on_analysis_stack(|| {
                check_original(
                    &provisioned.source,
                    &options,
                    discover_r_home(),
                    SCRIPT_TIME_LIMIT,
                )
            });
            match baseline {
                Ok(()) => PASSED.into(),
                Err(error) => {
                    details["baseline_message"] = causes(&error).into();
                    Outcome::of_failure(&error).name().into()
                }
            }
        }
    };
    record(sampled, outcome, details)
}

fn record(sampled: &Sampled, outcome: Outcome, mut details: Value) -> Value {
    details["package"] = sampled.package.into();
    details["reason"] = sampled.reason.describe().into();
    details["outcome"] = outcome.name().into();
    details
}

fn causes(error: &VerifyError) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text.push_str("\ncaused by: ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

fn write_json(path: &Path, value: &Value) {
    fs::write(path, format!("{value:#}\n")).expect("census record");
}

fn environment() -> Value {
    let variable = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let version = run_r_output(
        &discover_r_home(),
        "",
        "cat(R.version.string, R.version$platform)",
    );
    json!({
        "r": String::from_utf8_lossy(&version.stdout),
        "container": variable("SLINKER_CENSUS_CONTAINER"),
        "snapshot": variable("SLINKER_CENSUS_SNAPSHOT"),
        "distribution": variable("SLINKER_CENSUS_DISTRIBUTION"),
        "slinker": variable("SLINKER_CENSUS_REVISION"),
        "policy": "every dependency outside base R is linked",
        "script_time_limit_seconds": SCRIPT_TIME_LIMIT.as_secs(),
    })
}

fn distinct(record: &Value, field: &str) -> BTreeSet<String> {
    record["blockers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|group| group["blockers"].as_array())
        .flatten()
        .map(|blocker| blocker[field].as_str().unwrap_or("none").to_owned())
        .collect()
}

fn blocked_packages(records: &[Value], field: &str, heading: &str) -> String {
    let mut packages: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for record in records {
        let found = distinct(record, field);
        for name in &found {
            let (all, alone) = packages.entry(name.clone()).or_default();
            *all += 1;
            *alone += usize::from(found.len() == 1);
        }
    }
    let mut ranked: Vec<_> = packages.into_iter().collect();
    ranked.sort_by_key(|(_, (all, _))| std::cmp::Reverse(*all));
    let mut text = format!(
        "\n| {heading} | Packages blocked | Blocked by nothing else |\n| --- | --- | --- |\n"
    );
    for (name, (all, alone)) in ranked {
        writeln!(text, "| {name} | {all} | {alone} |").expect("write to a string");
    }
    text
}

fn summarize(environment: &Value, records: &[Value]) -> String {
    let count =
        |matches: &dyn Fn(&Value) -> bool| records.iter().filter(|record| matches(record)).count();
    let on_cran = |record: &Value| record["reason"] != Reason::FailingControl.describe();
    let passed = |record: &Value| on_cran(record) && record["baseline"] == PASSED;
    let mut text = String::new();
    writeln!(
        text,
        "# CRAN census\n\n{} of {} packages whose own tests pass behave the same after linking, in all three states.\n\n{} CRAN packages sampled. {}, CRAN snapshot {}, slinker {}.\n\n| Package | Version | Chosen because | Own tests | Outcome | Detail |\n| --- | --- | --- | --- | --- | --- |",
        count(&|record| passed(record) && record["outcome"] == Outcome::Same.name()),
        count(&passed),
        count(&on_cran),
        environment["r"].as_str().unwrap_or_default(),
        environment["snapshot"].as_str().unwrap_or_default(),
        environment["slinker"].as_str().unwrap_or_default(),
    )
    .expect("write to a string");
    for record in records {
        let codes = distinct(record, "code");
        let removed: Vec<_> = record["report"]["removed"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|removed| removed["package"].as_str())
            .collect();
        let detail = if !codes.is_empty() {
            codes.into_iter().collect::<Vec<_>>().join(", ")
        } else if !removed.is_empty() {
            format!("removed {}", removed.join(", "))
        } else {
            first_line(&record["message"])
        };
        writeln!(
            text,
            "| {} | {} | {} | {} | {} | {detail} |",
            first_line(&record["package"]),
            first_line(&record["identity"]["version"]),
            first_line(&record["reason"]),
            first_line(&record["baseline"]),
            first_line(&record["outcome"]),
        )
        .expect("write to a string");
    }
    text.push_str(&blocked_packages(records, "code", "Blocker"));
    text.push_str(&blocked_packages(
        records,
        "package",
        "Package named by a blocker",
    ));
    text
}

fn first_line(value: &Value) -> String {
    let line = value.as_str().unwrap_or("not recorded").lines().next();
    line.unwrap_or_default().replace('|', "\\|")
}

#[test]
#[ignore = "downloads CRAN packages; the census workflow runs it"]
fn census_of_named_cran_packages() {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join("census");
    let packages = directory.join("packages");
    if directory.exists() {
        fs::remove_dir_all(&directory).expect("clear the last census");
    }
    fs::create_dir_all(&packages).expect("census directory");
    let path = |sampled: &Sampled| packages.join(format!("{}.json", sampled.package));
    let environment = environment();
    write_json(&directory.join("environment.json"), &environment);
    for sampled in SAMPLE {
        write_json(
            &path(sampled),
            &record(sampled, Outcome::Incomplete, json!({})),
        );
    }
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                while let Some(sampled) = SAMPLE.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Ok(record) = catch_unwind(AssertUnwindSafe(|| observe(sampled))) {
                        println!("{}: {}", sampled.package, first_line(&record["outcome"]));
                        write_json(&path(sampled), &record);
                    }
                }
            });
        }
    });
    let records: Vec<Value> = SAMPLE
        .iter()
        .map(|sampled| {
            let text = fs::read_to_string(path(sampled)).expect("a record for every package");
            serde_json::from_str(&text).expect("census record")
        })
        .collect();
    fs::write(
        directory.join("summary.md"),
        summarize(&environment, &records),
    )
    .expect("census summary");
    for (sampled, record) in SAMPLE.iter().zip(&records) {
        let outcome = &record["outcome"];
        if sampled.reason == Reason::FailingControl {
            assert_eq!(outcome, Outcome::BaselineFailed.name());
        }
        for unacceptable in [Outcome::Different, Outcome::Incomplete] {
            assert_ne!(outcome, unacceptable.name(), "{}", sampled.package);
        }
    }
    assert!(
        records
            .iter()
            .any(|record| record["outcome"] == Outcome::Same.name()),
        "nothing was linked"
    );
}
