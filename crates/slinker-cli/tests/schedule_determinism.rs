mod common;

use slinker_core::TargetEnvironmentRequest;
use slinker_core::analysis::{ANALYSIS_STACK_BYTES, ExplanationDag, Linker, Schedule};
use slinker_core::cache::CacheLocation;
use slinker_core::package::PackageStore;
use std::path::Path;

const PACKAGES: [&str; 2] = ["compiler", "grid"];
const THREAD_COUNTS: [usize; 3] = [1, 3, 16];
const SCHEDULES: [Schedule; 6] = [
    Schedule::Fifo,
    Schedule::Lifo,
    Schedule::Seeded(1),
    Schedule::Seeded(2),
    Schedule::Seeded(3),
    Schedule::Seeded(0xdead_beef),
];

fn rendered(r_home: &Path, package: &str, threads: usize, schedule: Schedule) -> String {
    let mut request = TargetEnvironmentRequest::new(r_home.to_path_buf());
    if let Some(libraries) = std::env::var_os("R_LIBS_USER") {
        request.libraries = std::env::split_paths(&libraries).collect();
    }
    let target = request.capture().expect("capture the target R libraries");
    let store = PackageStore::new(target.clone(), CacheLocation::Disabled).expect("package store");
    let plan = Linker::new(store, threads)
        .with_schedule(schedule)
        .analyze(package)
        .unwrap_or_else(|error| panic!("analyze {package}: {error}"));
    let graph = ExplanationDag::from_plan(&plan, &target, package).expect("explanation graph");
    serde_json::to_string(&graph).expect("serialize explanation graph")
}

fn check(package: &str, threads: usize) {
    let r_home = common::discover_r_home();
    let reference = rendered(&r_home, package, THREAD_COUNTS[0], SCHEDULES[0]);
    for schedule in SCHEDULES {
        assert!(
            reference == rendered(&r_home, package, threads, schedule),
            "{package} analysis at quiescence differs with --threads {threads} under {schedule:?}"
        );
    }
    println!(
        "{package}: identical with {threads} threads for {} schedules",
        SCHEDULES.len()
    );
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments = std::env::args_os().skip(1).collect::<Vec<_>>();
    let given = |name: &str| arguments.iter().any(|argument| argument == name);
    if given("__r-worker") {
        let protocol = arguments.get(1).ok_or("missing worker protocol path")?;
        return Ok(slinker_r_worker::run(Path::new(protocol))?);
    }
    let checks = PACKAGES
        .iter()
        .flat_map(|package| THREAD_COUNTS.map(|threads| (*package, threads)))
        .map(|(package, threads)| {
            (
                format!("{package}_with_{threads}_threads"),
                package,
                threads,
            )
        })
        .collect::<Vec<_>>();
    if given("--list") {
        if !given("--ignored") {
            for (name, ..) in &checks {
                println!("{name}: test");
            }
        }
        return Ok(());
    }
    let exact = given("--exact");
    for (name, package, threads) in checks {
        if exact && !given(&name) {
            continue;
        }
        std::thread::Builder::new()
            .stack_size(ANALYSIS_STACK_BYTES)
            .spawn(move || check(package, threads))?
            .join()
            .map_err(|_| "schedule determinism check failed")?;
    }
    Ok(())
}
