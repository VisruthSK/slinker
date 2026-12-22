mod common;

use std::process::Command;

fn slinker(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_slinker"))
        .args(args)
        .output()
        .expect("run slinker binary")
}

#[test]
fn version_reports_package_version() {
    let output = slinker(&["--version"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    assert_eq!(
        stdout.trim(),
        format!("slinker {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_lists_public_commands_only() {
    let output = slinker(&["--help"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    for command in ["build", "check", "analyze", "why", "path", "R_HOME"] {
        assert!(stdout.contains(command), "{command} missing from help");
    }
    assert!(!stdout.contains("__r-worker"));
}

#[test]
fn mistyped_command_suggests_the_closest_one() {
    let output = slinker(&["biuld"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("utf-8 stderr");
    assert!(stderr.contains("'build'"), "{stderr}");
}

#[test]
fn unknown_option_is_rejected_before_analysis() {
    let output = slinker(&["analyze", "glue", "--bogus", "yaml"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).expect("utf-8 stderr");
    assert!(stderr.contains("--bogus"));
}

fn slinker_with_cache(args: &[&str], cache: &std::path::Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_slinker"))
        .args(args)
        .env("SLINKER_CACHE_DIR", cache)
        .output()
        .expect("run slinker binary")
}

#[test]
fn cache_commands_measure_clean_and_prune() {
    let cache = tempfile::tempdir().expect("cache directory");
    let run = |args: &[&str]| {
        let output = slinker_with_cache(args, cache.path());
        assert!(output.status.success(), "{args:?}");
        String::from_utf8(output.stdout).expect("cache output")
    };
    assert_eq!(run(&["cache", "size"]).trim(), "0 B");
    assert_eq!(
        run(&["cache", "dir"]).trim(),
        cache.path().display().to_string()
    );

    slinker_with_cache(&["analyze", "stats4", "--json"], cache.path());
    assert_ne!(run(&["cache", "size"]).trim(), "0 B");
    assert_ne!(
        run(&["cache", "clean", "stats4"]).trim(),
        "removed 0 entries"
    );
    assert_eq!(
        run(&["cache", "clean", "stats4"]).trim(),
        "removed 0 entries"
    );

    let obsolete = cache.path().join("analysis").join("obsolete-schema");
    std::fs::create_dir(&obsolete).expect("obsolete schema");
    std::fs::write(obsolete.join("cache.sqlite"), [0; 2048]).expect("obsolete database");
    assert_eq!(run(&["cache", "prune"]).trim(), "removed 2.0 KiB");
    assert!(!obsolete.exists());
    assert_ne!(run(&["cache", "size"]).trim(), "0 B");

    run(&["cache", "clean"]);
    assert_eq!(run(&["cache", "size"]).trim(), "0 B");
}

#[test]
fn package_roles_form_a_retention_tree_without_escapes_when_piped() {
    let cache = tempfile::tempdir().expect("cache directory");
    let output = Command::new(env!("CARGO_BIN_EXE_slinker"))
        .args(["analyze", "rlang"])
        .args(common::user_library_arguments())
        .env("SLINKER_CACHE_DIR", cache.path())
        .output()
        .expect("run slinker binary");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).expect("utf-8 output");
    assert!(!text.contains('\u{1b}'));
    let tree = text
        .split("package roles\n")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .expect("package roles section");
    let lines = tree.lines().collect::<Vec<_>>();
    assert_eq!(
        lines[0],
        format!("rlang {} root", lines[0].split(' ').nth(1).unwrap())
    );
    let roles = [" root", " linked", " external"];
    let entries = lines
        .iter()
        .skip(1)
        .take_while(|line| !line.starts_with("no recorded path"))
        .collect::<Vec<_>>();
    assert!(!entries.is_empty(), "the root has at least one child");
    for line in &entries {
        let branch = line.trim_start_matches(['│', ' ']);
        assert!(
            branch.starts_with("├── ") || branch.starts_with("└── "),
            "{line}"
        );
        assert!(roles.iter().any(|role| line.ends_with(role)), "{line}");
    }
    assert!(entries.iter().any(|line| line.starts_with("└── ")));
}

#[test]
fn analyze_writes_the_same_document_to_a_file() {
    let work = tempfile::tempdir().expect("work directory");
    let output = work.path().join("stats4.json");
    let path = output.to_str().expect("UTF-8 path");
    let printed = slinker_with_cache(&["analyze", "stats4", "--json"], work.path());
    let written = slinker_with_cache(
        &["analyze", "stats4", "--json", "--output", path],
        work.path(),
    );
    assert!(printed.status.success() && written.status.success());
    assert!(printed.stdout == std::fs::read(&output).expect("document"));
    let report: serde_json::Value = serde_json::from_slice(&written.stdout).expect("report");
    assert_eq!(report["status"], "analyzed");
    assert_eq!(report["package"], "stats4");
    assert_eq!(report["output"], path);
}
