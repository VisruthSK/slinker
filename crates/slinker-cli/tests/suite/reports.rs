use crate::common::{LinkedFixture, assert_success, slinker};
use serde_json::Value;
use std::ffi::OsStr;
use std::process::Output;

const ROOT: (&str, &str) = ("export(use)\n", "use <- function(x) linkdep::run(x)\n");

fn unidentified_calls() -> LinkedFixture {
    LinkedFixture::new(
        (
            "export(run)\n",
            "all.method <- function(x) { found <- x$a; found(x) }\nformat.thing <- function(x) 'format'\nsecond <- function(x) { found <- x$second; found(x) }\nrun <- function(x) { chosen <- x$first; chosen(second(x)) }\n",
        ),
        ROOT,
    )
}

fn query(fixture: &LinkedFixture, command: &str, options: &[&str]) -> Output {
    let library = fixture.build_library();
    let mut arguments = vec![OsStr::new(command), fixture.root().as_os_str()];
    arguments.extend(options.iter().map(OsStr::new));
    arguments.extend([OsStr::new("--lib"), library.as_os_str()]);
    let output = slinker(&arguments);
    assert_success(&output, command);
    output
}

fn analysis(fixture: &LinkedFixture, options: &[&str]) -> Value {
    let options = [&["--json"], options].concat();
    serde_json::from_slice(&query(fixture, "analyze", &options).stdout).unwrap()
}

#[test]
fn why_names_the_unidentified_call_that_keeps_a_method() {
    let output = query(&unidentified_calls(), "why", &["linkdep::format.thing"]);
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(!report.contains("explicit root"), "{report}");
    assert!(report.contains("`chosen()` in linkdep::run"), "{report}");
}

#[test]
fn why_shows_the_path_to_a_method_that_the_program_also_calls() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            "format.helper <- function(x) x\nrun <- function(x) { chosen <- x$first; chosen(format.helper(x)) }\n",
        ),
        ROOT,
    );
    let output = query(&fixture, "why", &["linkdep::format.helper"]);
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(!report.contains("S3 method"), "{report}");
    assert!(report.contains("-> linkdep::format.helper"), "{report}");
}

#[test]
fn analysis_names_the_same_unidentified_call_for_any_thread_count() {
    let fixture = unidentified_calls();
    for threads in ["1", "8"] {
        let report = analysis(&fixture, &["--threads", threads]);
        let members = report["members"].as_array().unwrap();
        let root = report["roots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|root| {
                members[root["member"].as_u64().unwrap() as usize]["id"] == "linkdep::format.thing"
            })
            .unwrap();
        assert_eq!(root["reasons"][0], "unidentified_call", "{root}");
        assert_eq!(root["unidentified_call"]["callee"], "chosen", "{root}");
        let caller = root["unidentified_call"]["member"].as_u64().unwrap() as usize;
        assert_eq!(members[caller]["id"], "linkdep::run", "{root}");
    }
}

#[test]
fn analysis_lists_the_external_packages_that_the_description_imports() {
    let fixture = LinkedFixture::with_external(
        ("export(run)\n", "run <- function(x) x\n"),
        ("export(other)\n", "other <- function(x) x\n"),
        (
            "export(use)\n",
            "use <- function(x) if (requireNamespace('extdep', quietly = TRUE)) linkdep::run(x)\n",
        ),
    );
    let report = analysis(&fixture, &["--external", "extdep"]);
    let external = report["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["name"] == "extdep")
        .unwrap_or_else(|| panic!("extdep is not listed: {}", report["packages"]));
    assert_eq!(external["external"], true);
}
