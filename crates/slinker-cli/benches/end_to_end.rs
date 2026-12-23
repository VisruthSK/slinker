#[path = "../tests/common/mod.rs"]
mod common;
mod support;

use slinker_core::TargetEnvironment;
use slinker_core::analysis::{LinkIr, Linker};
use slinker_core::cache::CacheLocation;
use slinker_core::package::PackageStore;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[cfg(feature = "profile")]
#[global_allocator]
static ALLOCATOR: slinker_core::profile::heap::CountingAllocator =
    slinker_core::profile::heap::CountingAllocator;

const ANALYZED: [&str; 6] = ["R6", "jsonlite", "rlang", "cli", "callr", "testthat"];
const SOURCE_PACKAGES: [(&str, Expected); 2] = [
    (
        "here",
        Expected::Rejected("SemanticAmbiguity in rprojroot::has_file: eval()"),
    ),
    ("rebus.numbers", Expected::Published),
];
enum Expected {
    Published,
    Rejected(&'static str),
}

const DEFAULT_THREADS: usize = 4;

fn threads() -> usize {
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(DEFAULT_THREADS)
}

fn analyze(
    target: &TargetEnvironment,
    root: &str,
    cache: CacheLocation,
) -> (Duration, LinkIr, String) {
    #[cfg(feature = "profile")]
    slinker_core::profile::heap::begin_measurement();
    let start = Instant::now();
    let plan = PackageStore::new(target.clone(), cache)
        .and_then(|store| Linker::new(store, threads()).analyze(root))
        .unwrap_or_else(|error| panic!("analyze {root}: {error}"));
    let elapsed = start.elapsed();
    (elapsed, plan, heap_usage())
}

#[cfg(feature = "profile")]
fn heap_usage() -> String {
    let usage = slinker_core::profile::heap::usage();
    format!(
        "  heap peak {:>7.1} MiB  allocations {:>10}",
        usage.peak_mib, usage.allocations
    )
}

#[cfg(not(feature = "profile"))]
fn heap_usage() -> String {
    String::new()
}

fn report_analysis(name: &str, elapsed: Duration, plan: &LinkIr, heap: &str) {
    println!(
        "{name:<32} {:>9.3} s  bindings {:>6}  blockers {:>4}{heap}",
        elapsed.as_secs_f64(),
        plan.program().bindings().len(),
        plan.blockers().len()
    );
}

fn analyze_installed(r_home: &Path) {
    let target = support::target_request(r_home)
        .capture()
        .expect("capture the target R library universe");
    for root in ANALYZED {
        let (elapsed, plan, heap) = analyze(&target, root, CacheLocation::Disabled);
        report_analysis(&format!("analyze {root} cold"), elapsed, &plan, &heap);

        let warm = tempfile::tempdir().expect("warm cache directory");
        let directory = || CacheLocation::Directory(warm.path().to_path_buf());
        analyze(&target, root, directory());
        let (elapsed, plan, heap) = analyze(&target, root, directory());
        report_analysis(&format!("analyze {root} warm"), elapsed, &plan, &heap);
    }
}

fn provision(r_home: &Path, package: &str) -> (PathBuf, PathBuf) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("bench")
        .join(package);
    let source = root.join("source").join(package);
    let library = root.join("library");
    common::run_r_with_site_profile(
        r_home,
        &format!(
            r#"
            package <- {package}
            if (identical(unname(getOption("repos")["CRAN"]), "@CRAN@")) {{
              options(repos = c(CRAN = "https://cloud.r-project.org"))
            }}
            db <- available.packages()
            base <- c(rownames(installed.packages(priority = "base")), "R")
            fields <- c("Depends", "Imports", "LinkingTo")
            found <- tools::package_dependencies(package, db = db, which = fields, recursive = TRUE)
            required <- setdiff(unlist(found), base)
            dir.create({library}, recursive = TRUE, showWarnings = FALSE)
            missing <- setdiff(required, rownames(installed.packages({library}, noCache = TRUE)))
            if (length(missing)) install.packages(missing, lib = {library}, dependencies = FALSE)
            absent <- setdiff(required, rownames(installed.packages({library}, noCache = TRUE)))
            if (length(absent)) stop("could not install: ", toString(absent))
            if (!file.exists(file.path({source}, "DESCRIPTION"))) {{
              tarball <- download.packages(package, tempdir(), type = "source")[1, 2]
              untar(tarball, exdir = dirname({source}))
            }}
            "#,
            package = r_string(package),
            library = r_string(&library),
            source = r_string(&source),
        ),
    );
    (source, library)
}

fn build(r_home: &Path, package: &str, expected: &Expected) {
    let (source, library) = provision(r_home, package);
    let work = tempfile::tempdir().expect("build work directory");
    let output = work.path().join("output");
    let start = Instant::now();
    let result = Command::new(env!("CARGO_BIN_EXE_slinker"))
        .arg("build")
        .arg(&source)
        .arg("--lib")
        .arg(&library)
        .arg("--output")
        .arg(&output)
        .env("SLINKER_CACHE_DIR", work.path().join("cache"))
        .output()
        .expect("run slinker build");
    let elapsed = start.elapsed();
    let stderr = String::from_utf8_lossy(&result.stderr);
    let label = match expected {
        Expected::Published => {
            common::assert_success(&result, &format!("slinker build {package}"));
            assert!(output.exists(), "{package} build published nothing");
            "build"
        }
        Expected::Rejected(blocker) => {
            assert!(
                !result.status.success(),
                "unproven {package} build succeeded"
            );
            assert!(
                stderr.contains(blocker),
                "{package} failed without its expected blocker: {stderr}"
            );
            assert!(
                !output.exists(),
                "rejected {package} build published output"
            );
            "reject build"
        }
    };
    println!(
        "{:<32} {:>9.3} s",
        format!("{label} {package} cold"),
        elapsed.as_secs_f64()
    );
}

fn analyze_edit(r_home: &Path, package: &str) {
    let (source, library) = provision(r_home, package);
    let work = tempfile::tempdir().expect("edit work directory");
    let edited = work.path().join(package);
    copy_directory(&source, &edited);
    let analyze = |cache: &str| {
        let start = Instant::now();
        let result = Command::new(env!("CARGO_BIN_EXE_slinker"))
            .arg("analyze")
            .arg(&edited)
            .arg("--lib")
            .arg(&library)
            .arg("--json")
            .env("SLINKER_CACHE_DIR", work.path().join(cache))
            .output()
            .expect("run slinker analyze");
        let elapsed = start.elapsed();
        common::assert_success(&result, &format!("slinker analyze {package}"));
        (elapsed, analysis_result(&result.stdout))
    };
    let print = |label: &str, elapsed: Duration| {
        println!(
            "{:<32} {:>9.3} s",
            format!("analyze {package} {label}"),
            elapsed.as_secs_f64()
        );
    };
    let (cold_time, cold) = analyze("cache");
    print("source cold", cold_time);
    let (warm_time, warm) = analyze("cache");
    print("source warm", warm_time);
    assert!(cold == warm, "{package}: a warm run changed the result");
    let entry = std::fs::read_dir(edited.join("R"))
        .expect("package R directory")
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .min()
        .expect("a source file to edit");
    let mut text = std::fs::read_to_string(&entry).expect("read source file");
    text.push_str(
        "
.slinker_bench_edit <- function() NULL
",
    );
    std::fs::write(&entry, text).expect("edit source file");
    let (edit_time, incremental) = analyze("cache");
    print("one-edit", edit_time);
    let (_, fresh) = analyze("fresh-cache");
    assert!(
        incremental == fresh,
        "{package}: an edit on a warm cache disagrees with a cold run"
    );
}

fn analysis_result(document: &[u8]) -> [serde_json::Value; 5] {
    let mut document =
        serde_json::from_slice::<serde_json::Value>(document).expect("analysis document");
    ["members", "components", "edges", "roots", "diagnostics"].map(|part| {
        let value = document[part].take();
        assert!(value.is_array(), "analysis document has no {part}");
        value
    })
}

fn copy_directory(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create directory");
    for entry in std::fs::read_dir(from)
        .expect("list directory")
        .filter_map(std::result::Result::ok)
    {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_directory(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).expect("copy file");
        }
    }
}

fn r_string(value: impl AsRef<OsStr>) -> String {
    let value = value.as_ref().to_string_lossy().replace('\\', "/");
    format!("\"{}\"", value.replace('"', "\\\""))
}

fn run() {
    let r_home = common::discover_r_home();
    let selected = |section: &str| support::filter().is_none_or(|filter| section.contains(&filter));
    if selected("analyze") {
        analyze_installed(&r_home);
    }
    if selected("build") {
        for (package, expected) in &SOURCE_PACKAGES {
            build(&r_home, package, expected);
            analyze_edit(&r_home, package);
        }
    }
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    support::main(run)
}
