use crate::common::{LinkedFixture, assert_success};

const TOOLS: &str =
    "list(quiet = function() state$ran <- 'quiet', loud = function() { cat('loud\\n'); 'loud' })";

fn fixture(namespace: &str, tools: &str, code: &str, hook: &str) -> LinkedFixture {
    LinkedFixture::new(
        (
            &format!("export(run)\n{namespace}"),
            &format!(
                "state <- new.env()\ntools <- {tools}\n{code}\n.onLoad <- function(libname, pkgname) {{ {hook} }}\nrun <- function(name) c(state$ran, tools[[name]]())\n"
            ),
        ),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function(name) run(name)\n",
        ),
    )
}

fn assert_blocks(namespace: &str, tools: &str, code: &str, hook: &str) {
    let fixture = fixture(namespace, tools, code, hook);
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "{hook} was accepted");
    assert!(!fixture.output().exists());
    assert!(
        stderr.contains("Linked load hook runs `cat`"),
        "{hook}: {stderr}"
    );
}

fn classed() -> String {
    format!("structure({TOOLS}, class = 'toolset')")
}

#[test]
fn calling_one_member_runs_only_that_member_and_keeps_the_others() {
    for (tools, hook) in [
        (TOOLS, "tools$quiet()"),
        (&classed(), "tools$quiet()"),
        (TOOLS, "tools[['quiet']]()"),
        (
            &classed(),
            "tools$quiet(); makeActiveBinding('status', function() 'ready', environment(anchor))",
        ),
    ] {
        let fixture = fixture("", tools, "anchor <- function() NULL", hook);
        assert_success(&fixture.build(), hook);
        fixture.assert_behavior(
            "stopifnot(identical(linkroot::use('loud'), c('quiet', 'loud')), identical(linkroot::use('quiet'), c('quiet', 'quiet')))",
        );
    }
}

#[test]
fn a_called_member_is_settled_beside_a_package_that_has_no_r_code() {
    let fixture = fixture(
        "",
        "list(quiet = function() state$ran <- 'quiet', rows = function() nrow(datasets::iris))",
        "",
        "tools$quiet()",
    );
    assert_success(&fixture.build(), "build beside datasets");
    fixture.assert_behavior("stopifnot(identical(linkroot::use('rows'), c('quiet', '150')))");
}

#[test]
fn the_called_member_runs() {
    assert_blocks("", TOOLS, "", "tools$loud()");
}

#[test]
fn a_member_reached_another_way_runs() {
    for hook in [
        "tools$quiet(); for (tool in tools) tool()",
        "tools$quiet(); other <- tools$loud; other()",
    ] {
        assert_blocks("", TOOLS, "", hook);
    }
}

#[test]
fn a_member_is_found_by_partial_and_computed_names() {
    assert_blocks("", TOOLS, "", "tools$lou()");
    assert_blocks("", TOOLS, "", "name <- 'loud'; tools[[name]]()");
}

#[test]
fn a_repeated_name_runs_the_first_member() {
    let repeated = format!("c(list(quiet = function() cat('first\\n')), {TOOLS})");
    assert_blocks("", &repeated, "", "tools$quiet()");
    let fixture = fixture(
        "",
        &format!("c({TOOLS}, list(quiet = function() cat('second\\n')))"),
        "",
        "tools$quiet()",
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use('loud'), c('quiet', 'loud')))");
}

#[test]
fn a_method_that_extracts_members_runs_every_member() {
    let extract = "function(x, name) { unclass(x)[['loud']](); function() NULL }";
    assert_blocks(
        "S3method('$', toolset)\n",
        &classed(),
        &format!("`$.toolset` <- {extract}"),
        "tools$quiet()",
    );
    assert_blocks(
        "S3method('$', toolset, extract_member)\n",
        &classed(),
        &format!("extract_member <- {extract}"),
        "tools$quiet()",
    );
    assert_blocks(
        "",
        &classed(),
        "",
        &format!("`$.toolset` <- {extract}; tools$quiet()"),
    );
    assert_blocks(
        "",
        &classed(),
        &format!("extract_member <- {extract}"),
        "registerS3method('$', 'toolset', extract_member); tools$quiet()",
    );
    assert_blocks(
        "",
        &classed(),
        &format!("extract_member <- {extract}"),
        "assign('$.toolset', extract_member, envir = topenv()); tools$quiet()",
    );
    assert_blocks(
        "",
        &classed(),
        &format!("extract_member <- {extract}"),
        "frame <- environment(); frame[['$.toolset']] <- extract_member; tools$quiet()",
    );
}

#[test]
fn a_replaced_member_runs() {
    assert_blocks(
        "",
        TOOLS,
        "",
        "tools$quiet <<- function() cat('replaced\\n'); tools$quiet()",
    );
}
