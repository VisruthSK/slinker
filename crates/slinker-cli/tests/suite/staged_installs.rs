use crate::common::same_install::assert_same_install;
use crate::common::{LinkedFixture, assert_success, discover_r_home, r_executable, run_r, tree};
use slinker_core::source::freeze_and_stage;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const DESCRIPTION: &str = "Package: staged\nVersion: 1.0.0\nTitle: Fixture\nDescription: Every kind of source package.\nAuthor: A B\nMaintainer: A B <a@example.com>\nLicense: MIT\nEncoding: UTF-8\n";
const HELP: &str = "\\name{run}\n\\alias{run}\n\\title{Run}\n\\description{Runs.}\n\\usage{run(x = 1)}\n\\arguments{\\item{x}{A number.}}\n";

struct SourceFixture {
    work: tempfile::TempDir,
    r_home: PathBuf,
}

impl SourceFixture {
    fn new(files: &[(&str, &str)]) -> Self {
        let fixture = Self {
            work: tempfile::tempdir().expect("work directory"),
            r_home: discover_r_home(),
        };
        fixture.write("DESCRIPTION", DESCRIPTION);
        fixture.write("NAMESPACE", "export(run)\n");
        fixture.write("R/run.R", "run <- function(x = 1) {\n  x + 1\n}\n");
        for (path, contents) in files {
            fixture.write(path, contents);
        }
        fixture
    }

    fn source(&self) -> PathBuf {
        self.work.path().join("staged")
    }

    fn write(&self, path: &str, contents: &str) {
        let path = self.source().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("package directory");
        fs::write(&path, contents).expect("package file");
        #[cfg(unix)]
        if path.file_name().is_some_and(|name| name == "configure") {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("executable");
        }
    }

    fn save(&self, path: &str, code: &str) {
        let target = self.source().join(path);
        fs::create_dir_all(target.parent().expect("parent")).expect("package directory");
        let target = target.to_string_lossy().replace('\\', "/");
        run_r(
            &self.r_home,
            "",
            &format!("{code}\nsave(value, file = '{target}')"),
        );
    }

    fn r_command(&self, arguments: &[&str]) {
        let output = Command::new(r_executable(&self.r_home))
            .arg("CMD")
            .args(arguments)
            .current_dir(self.work.path())
            .output()
            .expect("R command");
        assert_success(&output, "R command");
    }

    fn assert_staged_as_r_builds_and_installs_it(&self) {
        self.r_command(&[
            "build",
            "--no-build-vignettes",
            "--no-manual",
            "--no-resave-data",
            "staged",
        ]);
        let work = self.work.path().to_string_lossy().replace('\\', "/");
        run_r(
            &self.r_home,
            "",
            &format!(
                "utils::untar('{work}/staged_1.0.0.tar.gz', exdir = '{work}/built', tar = 'internal')"
            ),
        );
        let built = self.work.path().join("built/staged");
        fs::copy(self.source().join("DESCRIPTION"), built.join("DESCRIPTION"))
            .expect("author's DESCRIPTION");

        let (snapshot, staged) =
            freeze_and_stage(&self.source(), &self.r_home, &[]).expect("staged package");
        assert_eq!(
            without_help_cache(&built),
            without_help_cache(snapshot.root())
        );

        fs::create_dir(self.work.path().join("library")).expect("library");
        self.r_command(&[
            "INSTALL",
            "--no-test-load",
            "--library=library",
            "built/staged",
        ]);
        assert_same_install(
            &self.r_home,
            &self.work.path().join("library/staged"),
            staged.package_root(),
        );
    }
}

fn without_help_cache(source: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    tree(source)
        .into_iter()
        .filter(|(path, _)| !path.starts_with("build"))
        .collect()
}

#[test]
fn a_plain_package_is_staged_as_r_builds_and_installs_it() {
    SourceFixture::new(&[
        ("man/run.Rd", HELP),
        ("tests/run.R", "staged::run()\n"),
        ("notes/scratch.txt", "left out\n"),
        (".Rbuildignore", "^notes$\n"),
    ])
    .assert_staged_as_r_builds_and_installs_it();
}

#[test]
fn installed_files_and_classes_are_staged_as_r_installs_them() {
    SourceFixture::new(&[
        ("inst/extra/note.txt", "a note\n"),
        ("man/run.Rd", HELP),
        (
            "NAMESPACE",
            "export(run)\nexportClasses(Held)\nS3method(\"[\", held)\nimportFrom(methods, setClass)\n",
        ),
        (
            "R/classes.R",
            "setClass('Held', representation(value = 'numeric'))\n`[.held` <- function(x, i) x\n",
        ),
    ])
    .assert_staged_as_r_builds_and_installs_it();
}

#[test]
fn data_and_sysdata_are_staged_as_r_installs_them() {
    let fixture = SourceFixture::new(&[
        ("DESCRIPTION", &format!("{DESCRIPTION}LazyData: true\n")),
        ("data/numbers.csv", "n\n1\n2\n"),
        ("data/script.R", "script <- stats::median(1:3)\n"),
    ]);
    fixture.save("R/sysdata.rda", "value <- c(saved = 1)");
    fixture.assert_staged_as_r_builds_and_installs_it();
}

#[test]
fn compiled_and_configured_packages_are_staged_as_r_installs_them() {
    let script =
        "#!/bin/sh\nmkdir -p inst/configured\nprintf 'configured\\n' > inst/configured/value\n";
    SourceFixture::new(&[
        ("configure", script),
        ("configure.win", script),
        ("NAMESPACE", "export(run)\nuseDynLib(staged, one)\n"),
        ("R/run.R", "run <- function() .Call(one)\n"),
        (
            "src/one.c",
            "#include <Rinternals.h>\nSEXP one(void) { return ScalarInteger(1); }\n",
        ),
    ])
    .assert_staged_as_r_builds_and_installs_it();
}

#[test]
fn help_pages_that_run_code_are_staged_as_r_installs_them() {
    SourceFixture::new(&[(
        "man/run.Rd",
        "\\name{run}\n\\alias{run}\n\\title{Run}\n\\description{\\Sexpr[stage=build,results=text]{head(letters, 1)}}\n",
    )])
    .assert_staged_as_r_builds_and_installs_it();
}

#[test]
fn a_help_page_r_cannot_install_fails_the_build() {
    let nameless = "\\title{Run}\n\\description{Runs.}\n";
    for inst in [&[][..], &[("inst/note.txt", "a note\n")]] {
        let fixture = SourceFixture::new(&[&[("man/run.Rd", nameless)], inst].concat());
        let output = fixture.work.path().join("generated");
        let result = Command::new(env!("CARGO_BIN_EXE_slinker"))
            .arg("build")
            .arg(fixture.source())
            .arg("--output")
            .arg(&output)
            .output()
            .expect("run slinker");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "the build succeeded");
        assert!(
            stderr.contains("must exist and be unique in Rd files"),
            "{stderr}"
        );
        assert!(!output.exists());
    }
}

fn worker_starts(fixture: &LinkedFixture) -> u32 {
    let output = tempfile::tempdir().expect("output directory");
    let result = Command::new(env!("CARGO_BIN_EXE_slinker"))
        .arg("build")
        .arg(fixture.root())
        .arg("--output")
        .arg(output.path().join("generated"))
        .arg("--lib")
        .arg(fixture.build_library())
        .args(["--threads", "1"])
        .env("SLINKER_PROFILE", "1")
        .output()
        .expect("run slinker");
    assert_success(&result, "slinker build");
    String::from_utf8_lossy(&result.stderr)
        .lines()
        .find_map(|line| line.trim().strip_prefix("r_worker_startups"))
        .expect("worker starts")
        .trim()
        .parse()
        .expect("number of worker starts")
}

#[test]
fn only_saved_values_start_a_second_worker() {
    let functions = LinkedFixture::new(
        ("export(half)\n", "half <- function(x) x / 2\n"),
        ("export(run)\n", "run <- function() linkdep::half(1)\n"),
    );
    assert_eq!(worker_starts(&functions), 1);
    let saved = LinkedFixture::new(
        (
            "export(half)\n",
            "state <- new.env()\nstate$two <- 2\nhalf <- function(x) x / state$two\n",
        ),
        ("export(run)\n", "run <- function() linkdep::half(1)\n"),
    );
    assert_eq!(worker_starts(&saved), 2);
}

#[cfg(unix)]
#[test]
fn a_plain_package_starts_the_r_program_four_times() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let fixture = SourceFixture::new(&[("man/run.Rd", HELP)]);
    let home = fixture.work.path().join("counted-r");
    let log = fixture.work.path().join("starts");
    fs::create_dir_all(home.join("bin")).expect("R home");
    for entry in fs::read_dir(&fixture.r_home).expect("R home").flatten() {
        if entry.file_name() != "bin" {
            symlink(entry.path(), home.join(entry.file_name())).expect("link into the R home");
        }
    }
    for entry in fs::read_dir(fixture.r_home.join("bin"))
        .expect("R programs")
        .flatten()
    {
        if entry.file_name() != "R" {
            symlink(entry.path(), home.join("bin").join(entry.file_name())).expect("link");
        }
    }
    let script = fs::read_to_string(fixture.r_home.join("bin/R")).expect("R script");
    let script = script
        .lines()
        .map(|line| {
            if line.starts_with("R_HOME_DIR=") {
                format!("R_HOME_DIR='{}'", home.display())
            } else if line.trim_start().starts_with("exec ") && line.contains("R_binary") {
                format!(
                    "printf '%s\\n' \"R ${{args}} $*\" >> '{}'\n{line}",
                    log.display()
                )
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let counted = home.join("bin/R");
    fs::write(&counted, format!("{script}\n")).expect("counted R");
    fs::set_permissions(&counted, fs::Permissions::from_mode(0o755)).expect("executable");

    let path = std::env::var("PATH").expect("PATH");
    let library = fixture.work.path().join("library");
    fs::create_dir(&library).expect("library");
    let result = Command::new(env!("CARGO_BIN_EXE_slinker"))
        .arg("build")
        .arg(fixture.source())
        .arg("--output")
        .arg(fixture.work.path().join("generated"))
        .arg("--lib")
        .arg(&library)
        .env("PATH", format!("{}:{path}", home.join("bin").display()))
        .output()
        .expect("run slinker");
    assert_success(&result, "slinker build");
    let starts = fs::read_to_string(&log).expect("R starts");
    assert_eq!(starts.lines().count(), 4, "{starts}");
}
