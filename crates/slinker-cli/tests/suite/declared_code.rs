use crate::common::{LinkedFixture, assert_success};

fn linked(run: &str, root: &str) -> LinkedFixture {
    LinkedFixture::new(
        (
            "export(run, helper)\n",
            &format!("{run}\nhelper <- function(x) paste('helped', x)\n"),
        ),
        ("export(use)\nimportFrom(linkdep, run, helper)\n", root),
    )
}

fn assert_blocks(fixture: &LinkedFixture, reason: &str) {
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    assert!(stderr.contains(reason), "{stderr}");
}

const CALLER: &str = "use <- function(x) { double <- function(y) y * 2; run('double(x)') }\n";

#[test]
fn code_declared_as_evaluated_in_an_environment_builds() {
    for run in [
        "run <- function(text, envir = parent.frame()) { expr <- parse(text = text, keep.source = FALSE); declare(slinker(expr = evaluated_in(envir))); eval(expr, envir = envir) }",
        "run <- function(text, envir = parent.frame()) { declare(slinker(text = evaluated_in(envir))); eval(parse(text = text, keep.source = FALSE), envir) }",
    ] {
        let fixture = linked(run, CALLER);
        assert_success(&fixture.build(), "build declared evaluation");
        fixture.assert_behavior("stopifnot(identical(linkroot::use(3), 6))");
    }
}

#[test]
fn a_declaration_covers_only_its_code_in_its_environment() {
    for body in [
        "eval(expr, envir)",
        "declare(slinker(expr = evaluated_in(envir))); eval(expr)",
        "declare(slinker(expr = evaluated_in(envir))); eval(expr, other)",
        "declare(slinker(expr = evaluated_in(envir))); eval(text, envir)",
    ] {
        let fixture = linked(
            &format!(
                "run <- function(text, envir = parent.frame(), other = envir) {{ expr <- parse(text = text); {body} }}"
            ),
            CALLER,
        );
        assert_blocks(
            &fixture,
            "executable code and environment are not established",
        );
    }
}

fn glue(parameters: &str, text: &str, declared: &str) -> String {
    format!(
        "run <- function({parameters}, .envir = parent.frame()) {{\n  declare(slinker({declared} = evaluated_as_glue_in(.envir)))\n  fill({text}, .envir)\n}}\nfill <- function(text, envir) {{\n  declare(slinker(code = evaluated_in(envir)))\n  code <- gsub('^[^{{]*[{{]|[}}][^}}]*$', '', text)\n  paste0(sub('[{{].*$', '', text), eval(parse(text = code), envir))\n}}"
    )
}

#[test]
fn functions_named_in_literal_glue_text_are_kept() {
    for (parameters, text, declared) in [
        ("message", "message", "message"),
        ("...", "paste0(...)", "..."),
    ] {
        let fixture = linked(
            &glue(parameters, text, declared),
            "use <- function(x) run('value: {own(helper(x))}')\nown <- function(x) paste('own', x)\n",
        );
        assert_success(&fixture.build(), "build declared glue text");
        fixture.assert_behavior("stopifnot(identical(linkroot::use('a'), 'value: own helped a'))");
    }
}

#[test]
fn literal_text_that_names_a_linked_package_blocks() {
    for root in [
        "use <- function(x) run('value: {linkdep::helper(x)}')\n",
        "use <- function(x) run('value: {.val {linkdep:::helper(x)}}')\n",
        "use <- function(x) say('value: {linkdep::helper(x)}')\nsay <- function(text) run(text)\n",
        "use <- function(x) { text <- 'value: {linkdep::helper(x)}'; run(text) }\n",
    ] {
        let fixture = linked(&glue("message", "message", "message"), root);
        assert_blocks(&fixture, "linkdep::helper");
    }
}

#[test]
fn a_malformed_code_declaration_blocks() {
    for value in [
        "evaluated_in()",
        "evaluated_in(parent.frame())",
        "evaluated_in(absent)",
        "evaluated_as_glue_in(text, envir)",
    ] {
        let fixture = linked(
            &format!(
                "run <- function(text, envir = parent.frame()) {{ declare(slinker(text = {value})); eval(parse(text = text), envir) }}"
            ),
            CALLER,
        );
        assert_blocks(&fixture, "declaration for `text` must be");
    }
}
