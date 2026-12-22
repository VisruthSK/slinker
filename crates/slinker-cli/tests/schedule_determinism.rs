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
    render_with_cache(request, package, threads, schedule, CacheLocation::Disabled)
}

fn render_with_cache(
    request: TargetEnvironmentRequest,
    package: &str,
    threads: usize,
    schedule: Schedule,
    cache: CacheLocation,
) -> String {
    let target = request.capture().expect("capture the target R libraries");
    let store = PackageStore::new(target.clone(), cache).expect("package store");
    let plan = Linker::new(store, threads)
        .with_schedule(schedule)
        .analyze(package)
        .unwrap_or_else(|error| panic!("analyze {package}: {error}"));
    let graph = ExplanationDag::from_plan(&plan, &target, package).expect("explanation graph");
    serde_json::to_string(&graph).expect("serialize explanation graph")
}

fn parse_cache_edit() {
    use std::fs;
    let home = common::discover_r_home();
    let directory = tempfile::tempdir().unwrap();
    let package = directory.path().join("parseedit");
    let library = directory.path().join("library");
    fs::create_dir_all(package.join("R")).unwrap();
    fs::create_dir(&library).unwrap();
    fs::write(package.join("DESCRIPTION"), "Package: parseedit\nVersion: 1.0\nTitle: Parse Cache Test\nDescription: Test the analysis cache.\nLicense: MIT\nAuthor: Test Author\nMaintainer: Test Author <test@example.org>\n").unwrap();
    fs::write(package.join("NAMESPACE"), "export(run)\n").unwrap();
    fs::write(package.join("R/helper.R"), "helper <- function(x) abs(x)\n").unwrap();
    let render = |cache| {
        let mut request = TargetEnvironmentRequest::new(home.clone());
        request.libraries = vec![library.clone()];
        render_with_cache(request, "parseedit", 2, Schedule::Fifo, cache)
    };
    let cache = CacheLocation::Directory(directory.path().join("cache"));
    let mut before = None;
    for body in ["helper(x)", "sqrt(x)"] {
        fs::write(
            package.join("R/run.R"),
            format!("run <- function(x) {body}\n"),
        )
        .unwrap();
        common::install_package(&home, &package, &library);
        let reference = render(CacheLocation::Disabled);
        assert_ne!(before.as_ref(), Some(&reference));
        assert_eq!(reference, render(cache.clone()));
        assert_eq!(reference, render(cache.clone()));
        before = Some(reference);
    }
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
            println!("parse_cache_edit: test");
            for (name, ..) in &checks {
                println!("{name}: test");
            }
        }
        return Ok(());
    }
    let exact = given("--exact");
    if !exact || given("parse_cache_edit") {
        std::thread::Builder::new()
            .stack_size(ANALYSIS_STACK_BYTES)
            .spawn(parse_cache_edit)?
            .join()
            .map_err(|_| "parse cache edit check failed")?;
    }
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
