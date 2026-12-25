use crate::{JsonArg, OutputFormat, UniverseArgs, cache_location, discover_r_home};
use clap::Args;
use slinker_core::cache::save_report;
use slinker_core::verify::{DEFAULT_TIME_LIMIT, Report, Verdict, verify};
use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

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
    let report = verify(
        &args.path,
        &args.universe.options(),
        discover_r_home()?,
        Duration::from_secs(args.time_limit),
    )?;
    let mut document = serde_json::to_value(&report)?;
    let saved = if args.no_file {
        Ok(None)
    } else {
        save_report(
            &cache_location(),
            report.package(),
            format!("{document:#}\n").as_bytes(),
        )
    };
    let verdict = match (&saved, report.verdict()) {
        (Ok(_), Verdict::Same) => ExitCode::SUCCESS,
        (Err(_), _) | (_, Verdict::Different) => ExitCode::FAILURE,
    };
    match args.format() {
        OutputFormat::Json => {
            match &saved {
                Ok(file) => document["file"] = serde_json::to_value(file)?,
                Err(error) => document["file_error"] = error.to_string().into(),
            }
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
