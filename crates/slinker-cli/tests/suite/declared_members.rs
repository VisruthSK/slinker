use crate::common::{LinkedFixture, assert_success};

const OBJECT: &str = "label <- function(x) paste('label', x)\nhidden <- function(...) 'hidden'\nmake <- function() list(first = function(x) label(x), second = function(x) paste('second', x), size = 2)\n";

fn linked(run: &str) -> LinkedFixture {
    LinkedFixture::new(
        ("export(run)\n", &format!("{OBJECT}{run}\n")),
        ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
    )
}

fn assert_blocks(run: &str, reason: &str) {
    let fixture = linked(run);
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "{run} was accepted");
    assert!(!fixture.output().exists());
    assert!(stderr.contains(reason), "{run}: {stderr}");
}

#[test]
fn a_declared_member_name_picks_a_function_of_the_object() {
    let fixture = linked(
        "run <- function(type) { app <- make(); declare(slinker(type = one_of(names(app)))); c(do.call(app[[type]], list('a')), unlist(lapply('b', app[[type]]))) }",
    );
    assert_success(&fixture.build(), "build a declared member name");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use('first'), c('label a', 'label b')), identical(linkroot::use('second'), c('second a', 'second b')))",
    );
}

#[test]
fn a_declared_member_name_holds_in_a_loop_that_sets_it() {
    let fixture = linked(
        "run <- function(types) { app <- make(); app$size <- 3; for (each in types) { type <- each; declare(slinker(type = one_of(names(app)))); last <- do.call(app[[type]], list('a')) }; last }",
    );
    assert_success(&fixture.build(), "build a declared member name in a loop");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(c('second', 'first')), 'label a'))");
}

#[test]
fn an_undeclared_member_name_blocks() {
    for run in [
        "run <- function(type) { app <- make(); do.call(app[[type]], list('a')) }",
        "run <- function(type) { app <- make(); other <- make(); declare(slinker(type = one_of(names(other)))); do.call(app[[type]], list('a')) }",
        "run <- function(type, other) { app <- make(); declare(slinker(type = one_of(names(app)))); do.call(app[[other]], list('a')) }",
        "run <- function(type) { app <- make(); declare(slinker(type = one_of(names(app)))); do.call(type, list('a')) }",
    ] {
        assert_blocks(run, "looks up a name that is not a static string");
    }
}

#[test]
fn a_member_name_that_changes_after_its_declaration_blocks() {
    for change in [
        "type <- 'size'",
        "app <- list(first = 'hidden')",
        "app$first <- 'hidden'",
        "app[['first']] <- 'hidden'",
        "(function() app$first <<- 'hidden')()",
    ] {
        assert_blocks(
            &format!(
                "run <- function(type) {{ app <- make(); declare(slinker(type = one_of(names(app)))); {change}; do.call(app[[type]], list('a')) }}"
            ),
            "changes after declare()",
        );
    }
}

#[test]
fn a_member_name_that_picks_a_constant_contradicts_its_declaration() {
    for values in [
        "app <- list(first = 'hidden')",
        "app <- make(); type <- 'first'; app$first <- 'hidden'",
        "type <- 'first'; app <- list(first = 'hidden', second = label)",
    ] {
        assert_blocks(
            &format!(
                "run <- function(type) {{ {values}; declare(slinker(type = one_of(names(app)))); do.call(app[[type]], list('a')) }}"
            ),
            "the code stores something else there",
        );
    }
}

#[test]
fn a_malformed_member_name_declaration_blocks() {
    for value in [
        "names(app)",
        "one_of(names(app), s3('a'))",
        "one_of(names(app, type))",
        "one_of(names(absent))",
        "one_of(names(make()))",
        "one_of(length(app))",
    ] {
        assert_blocks(
            &format!(
                "run <- function(type) {{ app <- make(); declare(slinker(type = {value})); do.call(app[[type]], list('a')) }}"
            ),
            "declaration for `type` must be",
        );
    }
}
