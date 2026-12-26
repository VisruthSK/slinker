use super::*;
use crate::package::PackageName;
use crate::verify::Scope;

fn expectation(test: &str, kind: &str, message: &str) -> Expectation {
    Expectation {
        file: "test-a.R".into(),
        test: test.into(),
        kind: kind.into(),
        message: message.into(),
    }
}

fn testthat(expectations: Vec<Expectation>) -> Vec<ScriptRun> {
    vec![ScriptRun {
        script: "testthat.R".into(),
        evidence: Evidence::Expectations(expectations),
        stdout: String::new(),
        stderr: String::new(),
        finished: true,
        error: None,
        loaded_package: true,
    }]
}

fn script(stdout: &str) -> Vec<ScriptRun> {
    vec![ScriptRun {
        script: "script.R".into(),
        evidence: Evidence::Expressions(1),
        stdout: stdout.into(),
        stderr: String::new(),
        finished: true,
        error: None,
        loaded_package: true,
    }]
}

fn uses(scope: Scope, path: &str, test: Option<&str>) -> Exclusion {
    Exclusion {
        scope,
        path: path.into(),
        test: test.map(str::to_owned),
        package: PackageName::from("dep"),
        import: None,
    }
}

#[test]
fn a_missing_new_or_changed_result_is_a_difference() {
    let one = expectation("one", "success", "fine");
    let two = expectation("two", "success", "fine");
    let original = testthat(vec![one.clone(), two.clone()]);
    for changed in [
        vec![one.clone()],
        vec![one.clone(), one.clone()],
        vec![two.clone(), one.clone()],
        vec![one.clone(), two.clone(), two],
        vec![one.clone(), expectation("two", "skip", "fine")],
        vec![one, expectation("two", "success", "other")],
    ] {
        assert!(first_difference(&original, &testthat(changed), &[]).is_some());
    }
    assert_eq!(first_difference(&original, &original, &[]), None);
}

#[test]
fn a_change_in_output_error_or_loading_is_a_difference() {
    let original = script("1\n2\n");
    assert_eq!(first_difference(&original, &original, &[]), None);
    assert!(first_difference(&original, &script("1\n3\n"), &[]).is_some());
    assert!(first_difference(&original, &script("1\n"), &[]).is_some());
    let mut failed = original.clone();
    failed[0].error = Some("stopped".into());
    assert!(first_difference(&original, &failed, &[]).is_some());
    let mut unloaded = original.clone();
    unloaded[0].loaded_package = false;
    assert!(first_difference(&original, &unloaded, &[]).is_some());
}

#[test]
fn a_run_without_results_is_never_evidence() {
    let skipped = testthat(vec![expectation("one", "skip", "no")]);
    let mut empty_script = script("");
    empty_script[0].evidence = Evidence::Expressions(0);
    let mut unloaded = testthat(vec![expectation("one", "success", "")]);
    unloaded[0].loaded_package = false;
    for runs in [
        testthat(Vec::new()),
        skipped,
        empty_script,
        unloaded,
        Vec::new(),
    ] {
        assert!(require_evidence(State::Installed, &runs, &[]).is_err());
    }
}

#[test]
fn an_excluded_test_is_left_out_and_the_rest_still_count() {
    let original = testthat(vec![
        expectation("one", "success", ""),
        expectation("two", "success", ""),
    ]);
    let generated = testthat(vec![
        expectation("one", "error", "no package"),
        expectation("two", "success", ""),
    ]);
    let excluded = [uses(Scope::Test, "testthat/test-a.R", Some("one"))];
    assert_eq!(first_difference(&original, &generated, &excluded), None);
    assert_eq!(
        require_evidence(State::Absent, &original, &excluded).expect("evidence"),
        Compared {
            compared: 1,
            skipped: 0
        }
    );
    for everything in [
        uses(Scope::Support, "testthat/helper.R", None),
        uses(Scope::File, "testthat/test-a.R", None),
        uses(Scope::Script, "testthat.R", None),
    ] {
        assert!(require_evidence(State::Absent, &original, &[everything]).is_err());
    }
}

#[test]
fn a_crash_is_a_difference_even_when_some_tests_are_left_out() {
    let one = expectation("one", "success", "fine");
    let uses_dep = expectation("uses dep", "success", "fine");
    let original = testthat(vec![one.clone(), uses_dep]);
    let mut crashed = testthat(vec![one]);
    crashed[0].finished = false;
    crashed[0].error = Some("R stopped".into());
    let excluded = [uses(Scope::Test, "testthat/test-a.R", Some("uses dep"))];
    assert!(first_difference(&original, &crashed, &excluded).is_some());
}
