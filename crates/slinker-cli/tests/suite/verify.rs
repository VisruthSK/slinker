use crate::common::{
    LinkedFixture, discover_r_home, install_packages, run_r, tree, user_library_arguments,
};
use serde_json::Value;
use std::ffi::OsString;
use std::fs;
use std::process::{Command, Output};

const LINKED: (&str, &str) = (
    "export(twice, unused, bump)\n",
    "state <- new.env()\nstate$count <- 0\ntwice <- function(x) 2 * x\nunused <- function() 1\nbump <- function() {\n  state$count <- state$count + 1\n  state$count\n}\n",
);
const ROOT: (&str, &str) = (
    "export(four, bump)\n",
    "four <- function() linkdep::twice(2)\nbump <- function() linkdep::bump()\n",
);

struct Verified {
    output: Output,
    cache: tempfile::TempDir,
}

impl Verified {
    fn stdout(&self) -> String {
        String::from_utf8(self.output.stdout.clone()).expect("UTF-8 output")
    }

    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.output.stdout)
            .unwrap_or_else(|error| panic!("{error}\n{}\n{}", self.stdout(), self.stderr()))
    }

    fn saved(&self) -> Vec<Value> {
        let reports = self.cache.path().join("verify");
        if !reports.exists() {
            return Vec::new();
        }
        tree(&reports)
            .into_iter()
            .map(|(_, bytes)| serde_json::from_slice(&bytes).expect("saved report"))
            .collect()
    }

    fn assert_succeeds(&self) {
        assert!(
            self.output.status.success(),
            "{}\n{}",
            self.stdout(),
            self.stderr()
        );
    }

    fn assert_fails(&self, message: &str) {
        let stderr = self.stderr();
        assert!(!self.output.status.success(), "{}", self.stdout());
        assert!(stderr.contains(message), "{stderr}");
        assert_eq!(self.stdout(), "");
    }
}

fn package(root: (&str, &str), tests: &[(&str, &str)]) -> LinkedFixture {
    let fixture = LinkedFixture::new(LINKED, root);
    fixture.declare_root_dependencies("Imports: linkdep\nSuggests: testthat");
    for (path, contents) in tests {
        let path = fixture.root().join("tests").join(path);
        fs::create_dir_all(path.parent().expect("tests directory")).expect("tests directory");
        fs::write(path, contents).expect("test");
    }
    fixture
}

fn verify(fixture: &LinkedFixture, options: &[&str]) -> Verified {
    verify_with_cache(fixture, options, tempfile::tempdir().expect("cache"))
}

fn verify_with_cache(
    fixture: &LinkedFixture,
    options: &[&str],
    cache: tempfile::TempDir,
) -> Verified {
    let mut arguments: Vec<OsString> = vec!["verify".into(), "--lib".into()];
    arguments.push(fixture.build_library().into());
    arguments.extend(user_library_arguments());
    arguments.extend(options.iter().map(OsString::from));
    arguments.push(fixture.root().into());
    let output = Command::new(env!("CARGO_BIN_EXE_slinker"))
        .args(arguments)
        .env("SLINKER_CACHE_DIR", cache.path())
        .output()
        .expect("run slinker");
    Verified { output, cache }
}

const TESTTHAT: (&str, &str) = (
    "testthat.R",
    "library(testthat)\nlibrary(linkroot)\ntest_check('linkroot')\n",
);

#[test]
fn verify_accepts_a_package_that_behaves_the_same() {
    let fixture = package(
        ROOT,
        &[
            TESTTHAT,
            (
                "testthat/test-four.R",
                "test_that('four is four', expect_equal(four(), 4))\n\
                 test_that('linkdep agrees', expect_equal(four(), linkdep::twice(2)))\n\
                 test_that('later', skip('not now'))\n",
            ),
        ],
    );
    let verified = verify(&fixture, &["--json"]);
    verified.assert_succeeds();
    let report = verified.json();
    assert_eq!(report["status"], "same");
    assert_eq!(report["removed"][0]["package"], "linkdep");
    let states = report["states"].as_array().expect("states");
    let counts: Vec<_> = states
        .iter()
        .map(|state| {
            (
                state["state"].as_str().expect("state"),
                state["compared"].as_u64().expect("count"),
                state["skipped"].as_u64().expect("count"),
                state["excluded"].as_array().expect("exclusions").len(),
            )
        })
        .collect();
    assert_eq!(
        counts,
        [
            ("absent", 1, 1, 1),
            ("installed", 2, 1, 0),
            ("loaded", 2, 1, 0)
        ]
    );
    assert_eq!(states[0]["excluded"][0]["test"], "linkdep agrees");
    let saved = verified.saved();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0]["states"], report["states"]);
    let file = report["file"].as_str().expect("report path");
    assert!(std::path::Path::new(file).is_file());

    let verified = verify(&fixture, &["--no-file"]);
    verified.assert_succeeds();
    let summary = verified.stdout();
    assert!(summary.contains("linkroot 1.0.0 behaves the same without linkdep 1.0.0"));
    assert!(
        summary.contains("left out: testthat/test-four.R, test `linkdep agrees` uses `linkdep`")
    );
    assert!(verified.saved().is_empty());
}

#[test]
fn verify_reports_a_difference_in_each_state() {
    let name = "name <- paste0('link', 'dep')\n";
    let fixture = package(
        ROOT,
        &[
            (
                "a-absent.R",
                &format!("{name}library(linkroot)\ncat(nzchar(system.file(package = name)))\n"),
            ),
            (
                "b-installed.R",
                &format!(
                    "{name}visible <- nzchar(system.file(package = name))\nlibrary(linkroot)\ninvisible(four())\ncat(!visible || isNamespaceLoaded(name))\n"
                ),
            ),
            (
                "c-loaded.R",
                &format!(
                    "{name}loaded <- isNamespaceLoaded(name)\nlibrary(linkroot)\ninvisible(bump())\nif (loaded) cat(get('state', asNamespace(name))$count)\n"
                ),
            ),
        ],
    );
    let verified = verify(&fixture, &["--json"]);
    assert!(!verified.output.status.success());
    let report = verified.json();
    assert_eq!(report["status"], "different", "{report:#}");
    let scripts: Vec<_> = report["states"]
        .as_array()
        .expect("states")
        .iter()
        .map(|state| state["difference"]["script"].as_str())
        .collect();
    assert_eq!(
        scripts,
        [
            Some("a-absent.R"),
            Some("b-installed.R"),
            Some("c-loaded.R")
        ]
    );
    assert_eq!(verified.saved().len(), 1);
}

fn failed_tests(run: &Value) -> Vec<(&str, &str)> {
    run["expectations"]
        .as_array()
        .expect("expectations")
        .iter()
        .filter(|each| each["kind"] == "failure")
        .map(|each| {
            (
                each["test"].as_str().expect("test"),
                each["message"].as_str().expect("message"),
            )
        })
        .collect()
}

fn assert_two_failures(run: &Value) {
    let failed = failed_tests(run);
    assert_eq!(failed.len(), 2, "{run:#}");
    for ((test, message), name) in failed.iter().zip(["one", "two"]) {
        assert_eq!(*test, name);
        assert!(message.contains(&format!("{name} went wrong")), "{message}");
    }
    let stdout = run["stdout"].as_str().expect("output");
    assert!(stdout.contains("printed by one"), "{stdout}");
    assert!(stdout.contains("printed by two"), "{stdout}");
}

fn two_tests(condition: &str) -> String {
    ["one", "two"]
        .map(|name| {
            format!(
                "test_that('{name}', {{\n  cat('printed by {name}\\n')\n  expect_true({condition}, info = '{name} went wrong')\n}})\n"
            )
        })
        .concat()
}

#[test]
fn verify_saves_every_result_of_an_original_that_fails_its_own_tests() {
    let tests = two_tests("four() == 5");
    let fixture = package(ROOT, &[TESTTHAT, ("testthat/test-four.R", &tests)]);
    let verified = verify(&fixture, &[]);
    verified.assert_fails("the original package fails its own tests");
    assert!(verified.stderr().contains("full report: "));
    let saved = verified.saved();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0]["status"], "error");
    assert_eq!(saved[0]["runs"][0]["package"], "original");
    assert_two_failures(&saved[0]["runs"][0]["scripts"][0]);
    assert!(verify(&fixture, &["--no-file"]).saved().is_empty());
}

#[test]
fn verify_saves_every_failed_test_from_both_packages() {
    let tests = format!(
        "name <- paste0('link', 'dep')\nfour()\n{}",
        two_tests("nzchar(system.file(package = name))")
    );
    let fixture = package(ROOT, &[TESTTHAT, ("testthat/test-four.R", &tests)]);
    let verified = verify(&fixture, &["--json"]);
    assert!(!verified.output.status.success());
    let saved = verified.saved();
    let absent = &saved[0]["states"][0];
    assert_eq!(absent["state"], "absent");
    assert_two_failures(&absent["generated"][0]);
    let original = &absent["original"][0];
    assert!(failed_tests(original).is_empty(), "{original:#}");
    assert!(original["stdout"].to_string().contains("printed by two"));
}

#[test]
fn verify_leaves_out_only_tests_that_use_an_import_the_generated_package_dropped() {
    let fixture = package(
        (
            "importFrom(linkdep, twice)\nimportFrom(linkdep, unused)\nimportFrom(linkdep, bump)\nexport(four, bump)\n",
            "four <- function() twice(2)\n",
        ),
        &[
            TESTTHAT,
            (
                "testthat/test-names.R",
                "test_that('own', expect_equal(four(), 4))\n\
                 test_that('exported', expect_true(bump() > 0))\n\
                 test_that('imported', expect_equal(twice(2), 4))\n\
                 test_that('dropped', expect_equal(unused(), 1))\n\
                 test_that('replaced', {\n  local_mocked_bindings(twice = function(x) 5)\n  expect_true(four() > 0)\n})\n",
            ),
            (
                "testthat/test-local.R",
                "twice <- function(x) 'local'\ntest_that('local', expect_equal(twice(2), 'local'))\n",
            ),
        ],
    );
    let verified = verify(&fixture, &["--json"]);
    verified.assert_succeeds();
    for state in verified.json()["states"].as_array().expect("states") {
        assert_eq!(state["compared"], 5, "{state:#}");
        let excluded: Vec<_> = state["excluded"]
            .as_array()
            .expect("exclusions")
            .iter()
            .map(|each| (each["test"].as_str(), each["import"].as_str()))
            .collect();
        assert_eq!(excluded, [(Some("dropped"), Some("unused"))]);
    }
}

#[test]
fn verify_rejects_tests_that_change_between_runs() {
    let fixture = package(ROOT, &[("random.R", "library(linkroot)\nrunif(1)\n")]);
    let verified = verify(&fixture, &[]);
    verified.assert_fails("give different results each time");
    let runs = verified.saved()[0]["runs"].clone();
    let packages: Vec<_> = runs
        .as_array()
        .expect("runs")
        .iter()
        .map(|run| run["package"].as_str().expect("package"))
        .collect();
    assert_eq!(packages, ["original", "generated", "original"]);
    assert_ne!(runs[0]["scripts"], runs[2]["scripts"]);
}

#[test]
fn verify_prints_the_result_when_the_report_cannot_be_saved() {
    let fixture = package(ROOT, &[("four.R", "library(linkroot)\nfour()\n")]);
    let run = |options: &[&str]| {
        let cache = tempfile::tempdir().expect("cache");
        fs::write(cache.path().join("verify"), "not a directory").expect("block the reports");
        let verified = verify_with_cache(&fixture, options, cache);
        assert!(!verified.output.status.success(), "{}", verified.stdout());
        verified
    };
    let text = run(&[]);
    assert!(text.stdout().contains("behaves the same without linkdep"));
    assert!(!text.stdout().contains("full report"));
    assert!(text.stderr().contains("linkroot.json"), "{}", text.stderr());

    let json = run(&["--json"]);
    let report = json.json();
    assert_eq!(report["status"], "same");
    assert!(report["file"].is_null());
    let error = report["file_error"].as_str().expect("the failed save");
    assert!(error.contains("linkroot.json"), "{error}");
    assert_eq!(json.stderr(), "");
}

fn package_with_an_optional_package_of_its_dependency() -> LinkedFixture {
    let fixture = LinkedFixture::with_external(
        (
            "export(answer)\n",
            "answer <- function() if (requireNamespace('extdep', quietly = TRUE)) extdep::value() else 'none'\n",
        ),
        ("export(value)\n", "value <- function() 'optional'\n"),
        ("export(ask)\n", "ask <- function() linkdep::answer()\n"),
    );
    for (package, from, to) in [
        (fixture.root(), "linkdep, extdep", "linkdep"),
        (
            fixture.linked(),
            "Imports: tools",
            "Imports: tools\nSuggests: extdep",
        ),
    ] {
        let path = package.join("DESCRIPTION");
        let description = fs::read_to_string(&path).expect("DESCRIPTION");
        assert!(description.contains(from));
        fs::write(path, description.replace(from, to)).expect("DESCRIPTION");
    }
    let tests = fixture.root().join("tests");
    fs::create_dir(&tests).expect("tests directory");
    fs::write(tests.join("ask.R"), "library(linkroot)\nask()\n").expect("test");
    fixture
}

fn assert_optional_package_is_used(selection: &str, removed: &[&str]) {
    let fixture = package_with_an_optional_package_of_its_dependency();
    let verified = verify(&fixture, &["--json", selection, "extdep"]);
    verified.assert_succeeds();
    let report = verified.json();
    let packages: Vec<_> = report["removed"]
        .as_array()
        .expect("removed packages")
        .iter()
        .map(|removed| removed["package"].as_str().expect("package"))
        .collect();
    assert_eq!(packages, removed);
    for state in report["states"].as_array().expect("states") {
        let run = state["generated"][0].to_string();
        assert!(run.contains("optional"), "{run}");
    }
}

#[test]
fn verify_finds_an_external_optional_package_of_a_dependency() {
    assert_optional_package_is_used("--external", &["linkdep"]);
}

#[test]
fn verify_removes_a_linked_optional_package_of_a_dependency() {
    assert_optional_package_is_used("--link", &["extdep", "linkdep"]);
}

#[test]
fn verify_compares_tests_that_a_script_runs_directly() {
    let direct = |expected: u8| {
        let test = format!(
            "library(testthat)\nlibrary(linkroot)\ntest_that('four is right', expect_equal(four(), {expected}))\n"
        );
        verify(&package(ROOT, &[("direct.R", &test)]), &["--json"])
    };
    let verified = direct(4);
    verified.assert_succeeds();
    for state in verified.json()["states"].as_array().expect("states") {
        assert_eq!(state["compared"], 1);
        assert_eq!(
            state["generated"][0]["expectations"][0]["test"],
            "four is right"
        );
    }

    let failed = direct(5);
    assert!(!failed.output.status.success());
    let message = failed.json()["message"].to_string();
    assert!(message.contains("fails its own tests"), "{message}");
    assert!(message.contains("four is right"), "{message}");
}

#[test]
fn verify_stops_a_test_that_hangs() {
    let started = std::time::Instant::now();
    let child = "system2(file.path(R.home('bin'), 'Rscript'), c('-e', shQuote('Sys.sleep(600)')))";
    let fixture = package(
        ROOT,
        &[(
            "hangs.R",
            &format!(
                "library(testthat)\nlibrary(linkroot)\n{}{child}\n",
                two_tests("four() == 5")
            ),
        )],
    );
    let verified = verify(&fixture, &["--time-limit", "15"]);
    verified.assert_fails(
        "`hangs.R` was stopped after 15 seconds on the original package with dependencies installed",
    );
    assert!(started.elapsed().as_secs() < 300);
    assert_two_failures(&verified.saved()[0]["runs"][0]["scripts"][0]);
}

#[test]
fn verify_reports_a_blocked_build() {
    let fixture = package(
        (
            "export(run)\n",
            "run <- function(code) eval(code, linkdep::twice(2))\n",
        ),
        &[("run.R", "library(linkroot)\nrun(1)\n")],
    );
    let verified = verify(&fixture, &["--json"]);
    assert!(!verified.output.status.success());
    assert_eq!(verified.json()["status"], "blocked");
    assert!(verified.saved().is_empty());
}

fn assert_proves_nothing(tests: &[(&str, &str)], message: &str) {
    verify(&package(ROOT, tests), &[]).assert_fails(message);
}

#[test]
fn verify_never_passes_without_scripts_that_test_the_package() {
    assert_proves_nothing(&[], "no R scripts in `tests`");
    assert_proves_nothing(&[("empty.R", "")], "no result is left to compare");
    assert_proves_nothing(
        &[("other.R", "cat('no package here')\n")],
        "no result is left to compare",
    );
}

#[test]
fn verify_never_passes_when_every_script_uses_the_removed_package() {
    assert_proves_nothing(
        &[("uses.R", "library(linkroot)\nlinkdep::twice(2)\n")],
        "uses.R uses `linkdep`",
    );
}

#[test]
fn verify_never_passes_when_every_test_is_skipped() {
    assert_proves_nothing(
        &[
            TESTTHAT,
            (
                "testthat/test-skip.R",
                "test_that('later', skip('not now'))\n",
            ),
        ],
        "1 skipped",
    );
}

#[test]
fn verify_never_passes_when_testthat_records_nothing() {
    assert_proves_nothing(
        &[(
            "quiet.R",
            "library(testthat)\nlibrary(linkroot)\nexpect_equal(four(), 4)\n",
        )],
        "uses testthat but recorded no results",
    );
}

#[test]
fn verify_rejects_a_build_that_removes_nothing() {
    let fixture = package(
        ("export(five)\n", "five <- function() 5\n"),
        &[("five.R", "library(linkroot)\nfive()\n")],
    );
    fixture.declare_root_dependencies("Suggests: testthat");
    let description = fixture.root().join("DESCRIPTION");
    let text = fs::read_to_string(&description).expect("DESCRIPTION");
    fs::write(&description, text.replace("Imports: linkdep\n", "")).expect("DESCRIPTION");
    verify(&fixture, &[]).assert_fails("removed no dependencies");
}

#[test]
fn verify_rejects_tests_that_load_another_copy_of_the_package() {
    let fixture = package(ROOT, &[]);
    let other = tempfile::tempdir().expect("another library");
    install_packages(
        &discover_r_home(),
        &[fixture.linked(), fixture.root()],
        other.path(),
    );
    let library = other.path().to_string_lossy().replace('\\', "/");
    let tests = fixture.root().join("tests");
    fs::create_dir(&tests).expect("tests directory");
    fs::write(
        tests.join("other.R"),
        format!("library(linkroot, lib.loc = '{library}')\nfour()\n"),
    )
    .expect("test");
    verify(&fixture, &[]).assert_fails("the tests loaded `linkroot` from");
}

#[test]
fn a_test_process_reports_dependencies_in_the_wrong_state() {
    let fixture = package(ROOT, &[]);
    let library = fixture.build_library();
    let runner = include_str!("../../../slinker-core/src/verify/run.R");
    let work = tempfile::tempdir().expect("work directory");
    let empty = work.path().join("empty");
    fs::create_dir(&empty).expect("empty library");
    let script = work.path().join("script.R");
    fs::write(&script, "1\n").expect("script");
    let record = work.path().join("record.txt");
    let path = |path: &std::path::Path| format!("'{}'", path.to_string_lossy().replace('\\', "/"));
    for (libraries, before, state, message) in [
        (&library, "", "absent", "is still installed"),
        (&empty, "", "installed", "is not installed"),
        (&empty, "", "loaded", "is not installed"),
        (
            &library,
            "loadNamespace('linkdep')",
            "installed",
            "is loaded before the tests start",
        ),
    ] {
        run_r(
            &discover_r_home(),
            &library,
            &format!(
                "{before}\n({runner})('linkroot', {}, 'linkdep', '{state}', {}, {})",
                path(libraries),
                path(&script),
                path(&record)
            ),
        );
        let recorded = fs::read_to_string(&record).expect("record");
        assert!(recorded.starts_with("invalid\t"), "{state}: {recorded}");
        assert!(recorded.contains(message), "{state}: {recorded}");
    }
}
