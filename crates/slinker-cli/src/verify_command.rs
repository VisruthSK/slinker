use crate::{
    JsonArg, OutputFormat, UniverseArgs, cache_location, discover_r_home, failure_document,
    print_failure,
};
use clap::Args;
use serde_json::Value;
use slinker_core::cache::save_report;
use slinker_core::verify::{
    DEFAULT_TIME_LIMIT, Report, Stopped, StoppedReport, Verdict, VerifyError, verify,
};
use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

type Saved = slinker_core::Result<Option<PathBuf>>;

#[derive(Debug, Args)]
pub struct VerifyArgs {
    #[arg(default_value = ".", value_name = "PKG", help = "Source package root")]
    path: PathBuf,
    #[command(flatten)]
    universe: UniverseArgs,
    #[command(flatten)]
    json: JsonArg,
    #[arg(long, help = "Do not save the full report in slinker's cache")]
    no_file: bool,
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = DEFAULT_TIME_LIMIT.as_secs(),
        value_parser = clap::value_parser!(u64).range(1..),
        help = "Stop with an error when one test script runs longer than this"
    )]
    time_limit: u64,
}

impl VerifyArgs {
    pub fn format(&self) -> OutputFormat {
        self.json.format()
    }
}

pub fn run(args: &VerifyArgs) -> Result<ExitCode, Box<dyn Error>> {
    let report = match verify(
        &args.path,
        &args.universe.options(),
        discover_r_home()?,
        Duration::from_secs(args.time_limit),
    ) {
        Ok(report) => report,
        Err(Stopped {
            error,
            record: Some(record),
        }) => return stopped(args, &error, &record),
        Err(stopped) => return Err(stopped.into()),
    };
    let mut document = serde_json::to_value(&report)?;
    let saved = save(args, report.package(), &document);
    let verdict = match (&saved, report.verdict()) {
        (Ok(_), Verdict::Same) => ExitCode::SUCCESS,
        (Err(_), _) | (_, Verdict::Different) => ExitCode::FAILURE,
    };
    match args.format() {
        OutputFormat::Json => {
            name_file(&mut document, &saved)?;
            println!("{document:#}");
        }
        OutputFormat::Text => {
            print!("{}", summary(&report));
            if let Some(file) = saved? {
                println!("full report: {}", file.display());
            }
        }
    }
    Ok(verdict)
}

fn save(args: &VerifyArgs, package: &str, document: &Value) -> Saved {
    if args.no_file {
        return Ok(None);
    }
    save_report(
        &cache_location(),
        package,
        format!("{document:#}\n").as_bytes(),
    )
}

fn name_file(document: &mut Value, saved: &Saved) -> serde_json::Result<()> {
    match saved {
        Ok(file) => document["file"] = serde_json::to_value(file)?,
        Err(error) => document["file_error"] = error.to_string().into(),
    }
    Ok(())
}

fn stopped(
    args: &VerifyArgs,
    error: &VerifyError,
    record: &StoppedReport,
) -> Result<ExitCode, Box<dyn Error>> {
    let mut document = failure_document(error);
    if let (Value::Object(document), Value::Object(record)) =
        (&mut document, serde_json::to_value(record)?)
    {
        document.extend(record);
    }
    let saved = save(args, record.package(), &document);
    match args.format() {
        OutputFormat::Json => {
            name_file(&mut document, &saved)?;
            println!("{document:#}");
        }
        OutputFormat::Text => {
            print_failure(error);
            match saved {
                Ok(Some(file)) => eprintln!("full report: {}", file.display()),
                Ok(None) => {}
                Err(error) => print_failure(&error),
            }
        }
    }
    Ok(ExitCode::FAILURE)
}

fn summary(report: &Report) -> String {
    let removed: Vec<String> = report
        .removed()
        .iter()
        .map(|removed| format!("{} {}", removed.package, removed.version))
        .collect();
    let verdict = match report.verdict() {
        Verdict::Same => "behaves the same",
        Verdict::Different => "behaves differently",
    };
    let mut text = format!(
        "{} {} {verdict} without {}\n",
        report.package(),
        report.version(),
        removed.join(", ")
    );
    for state in report.states() {
        let verdict = if state.difference.is_some() {
            "different"
        } else {
            "same"
        };
        text.push_str(&format!(
            "  {:<10} {verdict:<10} {} compared, {} skipped, {} left out\n",
            state.state.as_str(),
            state.compared,
            state.skipped,
            state.excluded.len()
        ));
        if let Some(difference) = &state.difference {
            for line in difference.to_string().lines() {
                text.push_str(&format!("    {line}\n"));
            }
        }
        for exclusion in &state.excluded {
            text.push_str(&format!("    left out: {exclusion}\n"));
        }
    }
    text
}
