use crate::common::{LinkedFixture, assert_success, tree};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn fixture() -> LinkedFixture {
    LinkedFixture::new(
        ("export(half)\n", "half <- function(x) x / 2\n"),
        (
            "export(run)\n",
            "run <- function() c(linkdep::half(1.23456789), 1e5)\n",
        ),
    )
}

fn project(profile: &str) -> tempfile::TempDir {
    let project = tempfile::tempdir().expect("project directory");
    fs::write(project.path().join(".Rprofile"), profile).expect("project profile");
    project
}

fn build(fixture: &LinkedFixture, project: &Path, output: &Path, options: &[&Path]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_slinker"));
    command.arg("build").arg(fixture.root());
    command.arg("--output").arg(output);
    for library in options {
        command.arg("--lib").arg(library);
    }
    command
        .current_dir(project)
        .env_remove("R_PROFILE_USER")
        .output()
        .expect("run slinker")
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\\', "/"))
}

#[test]
fn a_project_profile_chooses_the_libraries_and_nothing_else() {
    let fixture = fixture();
    let library = fixture.build_library();
    let output = tempfile::tempdir().expect("output directory");
    let plain = output.path().join("plain");
    let named = build(&fixture, output.path(), &plain, &[&library]);
    assert_success(&named, "build with a named library");

    let profile = format!(
        "local({{\n  dir.create('renv', showWarnings = FALSE)\n  writeLines(as.character(Sys.getpid()), tempfile('run-', 'renv'))\n  .libPaths({})\n}})\noptions(OutDec = ',', digits = 3, scipen = -9, keep.source = TRUE, warn = 2)\nlibrary(linkdep)\nhalf <- function(x) stop('the profile was read')\ndeparse <- parse <- readRDS <- half\n",
        quoted(&library)
    );
    let project = project(&profile);
    let profiled = output.path().join("profiled");
    let found = build(&fixture, project.path(), &profiled, &[]);
    assert_success(&found, "build with the profile's library");
    assert_eq!(tree(&plain), tree(&profiled));
    let runs = fs::read_dir(project.path().join("renv"))
        .expect("profile runs")
        .count();
    assert_eq!(runs, 1);
}

#[test]
fn a_profile_that_quits_matters_only_when_it_chooses_the_libraries() {
    let fixture = fixture();
    let library = fixture.build_library();
    let project = project("quit(status = 0)\n");
    let output = project.path().join("generated");
    let failed = build(&fixture, project.path(), &output, &[]);
    assert!(!failed.status.success());
    let error = String::from_utf8_lossy(&failed.stderr).into_owned();
    assert!(error.contains(".Rprofile"), "{error}");
    assert!(error.contains("--lib"), "{error}");
    assert!(!output.exists());

    let named = build(&fixture, project.path(), &output, &[&library]);
    assert_success(&named, "build with a named library");
}
