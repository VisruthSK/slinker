use crate::guarded::{self, Limits, Outcome};
use crate::{Result, slinker, state};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const PACKAGES: &str = include_str!("../census.txt");
const WORKERS: usize = 2;

type Kinds = BTreeMap<String, usize>;

enum Surveyed {
    Analyzed(Kinds),
    Failed(String),
}

pub fn run(packages: &[String]) -> Result<bool> {
    let program = slinker()?;
    let packages = if packages.is_empty() {
        PACKAGES.lines().map(str::to_owned).collect()
    } else {
        packages.to_vec()
    };
    let next = AtomicUsize::new(0);
    let surveyed = Mutex::new(BTreeMap::new());
    std::thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                while let Some(package) = packages.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let result = survey(&program, package).unwrap_or_else(Surveyed::Failed);
                    surveyed
                        .lock()
                        .expect("no worker panics while holding the results")
                        .insert(package.clone(), result);
                }
            });
        }
    });
    let surveyed = surveyed
        .into_inner()
        .expect("no worker panics while holding the results");
    let saved = state().join("census.json");
    let mut history = match fs::read_to_string(&saved) {
        Ok(text) => serde_json::from_str(&text).map_err(|error| error.to_string())?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(error) => return Err(error.to_string()),
    };
    let complete = report(&surveyed, &history);
    history.extend(
        surveyed
            .into_iter()
            .filter_map(|(package, result)| match result {
                Surveyed::Analyzed(kinds) => Some((package, kinds)),
                Surveyed::Failed(_) => None,
            }),
    );
    serde_json::to_string(&history)
        .map_err(|error| error.to_string())
        .and_then(|text| fs::write(&saved, text).map_err(|error| error.to_string()))?;
    Ok(complete)
}

fn survey(program: &Path, package: &str) -> Result<Surveyed> {
    let work = tempfile::tempdir().map_err(|error| error.to_string())?;
    let [stdout, stderr] = ["stdout", "stderr"].map(|name| work.path().join(name));
    let run = guarded::run(
        Command::new(program)
            .args(["analyze", "--json", package])
            .env("SLINKER_CACHE_DIR", state().join("cache")),
        &stdout,
        &stderr,
        &Limits::default(),
    )
    .map_err(|error| error.to_string())?;
    if !matches!(run.outcome, Outcome::Exited(_)) {
        return Ok(Surveyed::Failed(run.describe()));
    }
    let document = fs::read_to_string(&stdout)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_default();
    let Some(diagnostics) = document["diagnostics"].as_array() else {
        let errors = fs::read_to_string(&stderr).unwrap_or_default();
        let reason = document["message"]
            .as_str()
            .or_else(|| errors.lines().next())
            .unwrap_or("no diagnostics in the output");
        return Ok(Surveyed::Failed(reason.to_owned()));
    };
    let mut kinds = Kinds::new();
    for diagnostic in diagnostics {
        let kind = diagnostic["kind"]
            .as_str()
            .ok_or("a diagnostic has no kind")?;
        *kinds.entry(kind.to_owned()).or_default() += 1;
    }
    Ok(Surveyed::Analyzed(kinds))
}

fn report(surveyed: &BTreeMap<String, Surveyed>, history: &BTreeMap<String, Kinds>) -> bool {
    let mut now = Kinds::new();
    let mut before = Kinds::new();
    let mut failed = 0;
    let mut clean = 0;
    let mut first = 0;
    for (package, result) in surveyed {
        match (result, history.get(package)) {
            (Surveyed::Failed(reason), _) => {
                failed += 1;
                println!("{package}: {}", reason.lines().next().unwrap_or_default());
            }
            (Surveyed::Analyzed(kinds), previous) => {
                let count = kinds.values().sum::<usize>();
                clean += usize::from(count == 0);
                add(&mut now, kinds);
                if let Some(previous) = previous {
                    add(&mut before, previous);
                    let old = previous.values().sum::<usize>();
                    if previous != kinds {
                        println!("{package}: {old} -> {count}");
                    }
                } else {
                    add(&mut before, kinds);
                    first += 1;
                }
            }
        }
    }
    println!(
        "{} analyzed, {clean} without diagnostics, {failed} failed, {first} for the first time; {} diagnostics",
        surveyed.len() - failed,
        now.values().sum::<usize>()
    );
    before.keys().for_each(|kind| {
        now.entry(kind.clone()).or_default();
    });
    for (kind, count) in &now {
        let old = before.get(kind).copied().unwrap_or_default();
        if old == *count {
            println!("{count:>6} {kind}");
        } else {
            println!("{count:>6} {kind} (was {old})");
        }
    }
    failed == 0
}

fn add(total: &mut Kinds, kinds: &Kinds) {
    for (kind, count) in kinds {
        *total.entry(kind.clone()).or_default() += count;
    }
}
