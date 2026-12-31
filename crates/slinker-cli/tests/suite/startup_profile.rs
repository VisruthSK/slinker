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
    build_in(fixture, project, output, options, &[])
}

fn build_in(
    fixture: &LinkedFixture,
    project: &Path,
    output: &Path,
    options: &[&Path],
    variables: &[(&str, &str)],
) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_slinker"));
    command.arg("build").arg(fixture.root());
    command.arg("--output").arg(output);
    for library in options {
        command.arg("--lib").arg(library);
    }
    command
        .current_dir(project)
        .env_remove("R_ENVIRON_USER")
        .env_remove("R_PROFILE_USER")
        .envs(variables.iter().copied())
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

const REMEMBERS_SETTINGS: &str = "settings <- list(\n  option = format(getOption('slinker.site')),\n  decimal = getOption('OutDec'),\n  variable = Sys.getenv('SLINKER_SITE'),\n  packages = Sys.getenv('R_DEFAULT_PACKAGES'),\n  checks = Sys.getenv('_R_CHECK_LENGTH_1_CONDITION_')\n)\nrun <- function() { linkdep::half(settings$decimal == '.') } # kept\n";

fn site_files(directory: &Path, library: &Path) -> (String, String) {
    let profile = directory.join("site.R");
    let environment = directory.join("site.Renviron");
    fs::write(
        &profile,
        format!(
            "options(slinker.site = 'site', OutDec = ',', digits = 3)\n.libPaths({})\n",
            quoted(library)
        ),
    )
    .expect("site profile");
    fs::write(&environment, "SLINKER_SITE=site\nR_KEEP_PKG_SOURCE=yes\n")
        .expect("site environment");
    (
        profile.to_string_lossy().into_owned(),
        environment.to_string_lossy().into_owned(),
    )
}

#[test]
fn site_files_and_shell_variables_do_not_change_the_generated_package() {
    let fixture = fixture();
    fs::write(fixture.root().join("R/code.R"), REMEMBERS_SETTINGS).expect("root code");
    let library = fixture.build_library();
    let directory = tempfile::tempdir().expect("directory");
    let plain = directory.path().join("plain");
    assert_success(
        &build(&fixture, directory.path(), &plain, &[&library]),
        "build with clean settings",
    );
    let empty = tempfile::tempdir().expect("another library");
    let (profile, environment) = site_files(directory.path(), empty.path());
    let settings = [
        ("R_PROFILE", profile.as_str()),
        ("R_ENVIRON", environment.as_str()),
        ("R_DEFAULT_PACKAGES", "stats"),
        ("R_COMPILE_PKGS", "0"),
        ("R_DISABLE_BYTECODE", "1"),
        ("R_ENABLE_JIT", "0"),
        ("R_KEEP_PKG_SOURCE", "yes"),
        ("R_KEEP_PKG_PARSE_DATA", "yes"),
        ("R_DEFAULT_SERIALIZE_VERSION", "2"),
        ("R_DEFAULT_SAVE_VERSION", "2"),
        ("_R_CHECK_LENGTH_1_CONDITION_", "true"),
        ("_R_COMPILE_PKGS_", "0"),
    ];
    let changed = directory.path().join("changed");
    assert_success(
        &build_in(&fixture, directory.path(), &changed, &[&library], &settings),
        "build with site files and shell variables",
    );
    assert_eq!(tree(&plain), tree(&changed));
}

#[test]
fn startup_files_can_choose_the_libraries() {
    let fixture = fixture();
    let library = fixture.build_library();
    let project = project("");
    fs::write(
        project.path().join(".Renviron"),
        format!(
            "R_LIBS_USER={}\n",
            library.to_string_lossy().replace('\\', "/")
        ),
    )
    .expect("project environment");
    let from_environment = project.path().join("environment");
    assert_success(
        &build(&fixture, project.path(), &from_environment, &[]),
        "build with the library in .Renviron",
    );

    let elsewhere = tempfile::tempdir().expect("directory");
    let (profile, _) = site_files(elsewhere.path(), &library);
    let from_site = elsewhere.path().join("site");
    assert_success(
        &build_in(
            &fixture,
            elsewhere.path(),
            &from_site,
            &[],
            &[("R_PROFILE", &profile)],
        ),
        "build with the library in the site profile",
    );
    assert_eq!(tree(&from_environment), tree(&from_site));
}

#[test]
fn shell_variables_can_choose_the_libraries_unless_they_are_named() {
    let fixture = fixture();
    let library = fixture.build_library();
    let directory = tempfile::tempdir().expect("directory");
    let plain = directory.path().join("plain");
    assert_success(
        &build(&fixture, directory.path(), &plain, &[&library]),
        "build with a named library",
    );
    let empty = tempfile::tempdir().expect("empty library");
    let location = library.to_string_lossy();
    for variable in ["R_LIBS", "R_LIBS_USER", "R_LIBS_SITE"] {
        let shell = [(variable, location.as_ref())];
        let found = directory.path().join(variable);
        assert_success(
            &build_in(&fixture, directory.path(), &found, &[], &shell),
            variable,
        );
        assert_eq!(tree(&plain), tree(&found));

        let named = directory.path().join(format!("named-{variable}"));
        let missing = build_in(&fixture, directory.path(), &named, &[empty.path()], &shell);
        assert!(!missing.status.success(), "{variable} was used with --lib");
        assert!(String::from_utf8_lossy(&missing.stderr).contains("linkdep"));
    }
}
