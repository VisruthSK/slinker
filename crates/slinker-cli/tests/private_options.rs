mod common;

use common::{LinkedFixture, assert_success};

const SETTER: &str = r#"
state <- new.env()
show <- function(x) paste('shown', helper(x))
helper <- function(x) toupper(x)
.onLoad <- function(libname, pkgname) {
    state$loaded <- TRUE
    if (is.null(getOption('reader.handler_message'))) {
        options(reader.handler_message = show)
    }
}
run <- function() state$loaded
"#;

const READER: &str = r#"
handle <- function(class) {
    option <- paste0('reader.handler_', class)
    handler <- getOption(option)
    if (is.null(handler)) 'unhandled' else handler('x')
}
"#;

const FLAG: [&str; 2] = ["--private-option", "linkdep::reader.handler_message"];

fn linked() -> (&'static str, &'static str) {
    ("export(run)\n", SETTER)
}

#[test]
fn an_option_nothing_linked_reads_is_dropped_with_its_value() {
    let fixture = LinkedFixture::new(
        linked(),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    );
    assert_success(&fixture.build_with(&FLAG), "build");
    let code = fixture.generated_code();
    assert!(!code.contains("toupper"), "{code}");
    fixture.assert_behavior("stopifnot(isTRUE(linkroot::use()))");
    fixture.assert_generated_behavior(
        "linkroot::use(); stopifnot(is.null(getOption('reader.handler_message')))",
    );
}

#[test]
fn an_option_linked_code_reads_becomes_private() {
    let fixture = LinkedFixture::new(
        linked(),
        (
            "importFrom(linkdep, run)\nexport(use, handle)\n",
            &format!("use <- function() run()\n{READER}"),
        ),
    );
    assert_success(&fixture.build_with(&FLAG), "build");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::handle('message'), 'shown X'), identical(linkroot::handle('other'), 'unhandled'))",
    );
    fixture.assert_behavior(
        "options(reader.handler_message = function(x) 'mine'); stopifnot(identical(linkroot::handle('message'), 'mine'))",
    );
    fixture.assert_generated_behavior(
        "linkroot::use(); stopifnot(is.null(getOption('reader.handler_message')))",
    );
}

#[test]
fn an_option_stays_as_written_when_a_package_is_external() {
    let fixture = LinkedFixture::with_external(
        linked(),
        ("export(handle)\n", READER),
        (
            "importFrom(linkdep, run)\nimportFrom(extdep, handle)\nexport(use)\n",
            "use <- function() { run(); handle('message') }\n",
        ),
    );
    assert_success(
        &fixture.build_with(&[FLAG[0], FLAG[1], "--external", "extdep"]),
        "build",
    );
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'shown X'))");
}

#[test]
fn an_option_needs_a_matching_declaration() {
    let fixture = LinkedFixture::new(
        linked(),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    );
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(
        stderr.contains("Linked load hook runs `options`"),
        "{stderr}"
    );
    let result = fixture.build_with(&["--private-option", "linkdep::reader.other"]);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    assert!(
        stderr.contains("--private-option linkdep::reader.other matches no statement"),
        "{stderr}"
    );
}
