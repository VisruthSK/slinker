use crate::common::{LinkedFixture, assert_success};

const EMBED: &str = "embed <- function(value) eval(bquote(function(x) list(.(value), x)))\n";

#[test]
fn a_value_embedded_in_a_function_body_keeps_its_attributes() {
    let fixture = LinkedFixture::new(
        (
            "export(day)\n",
            &format!("{EMBED}day <- embed(structure(1L, unit = 'day'))\n"),
        ),
        (
            "importFrom(linkdep, day)\nexport(use)\n",
            "use <- function() day(2)\n",
        ),
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(attr(linkroot::use()[[1L]], 'unit'), 'day'))");
}

#[test]
fn a_function_that_source_cannot_reproduce_keeps_its_package_calls() {
    let fixture = LinkedFixture::new(
        (
            "export(day)\n",
            "f <- function(x) x\nday <- eval(bquote(function(x) list(.(structure(1L, unit = 'day')), linkdep:::f(x))))\n",
        ),
        (
            "importFrom(linkdep, day)\nexport(use)\n",
            "use <- function() day(2)\n",
        ),
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(), list(structure(1L, unit = 'day'), 2)))",
    );
}

#[test]
fn a_function_that_source_cannot_reproduce_blocks_when_it_needs_a_rewrite() {
    let fixture = LinkedFixture::new(
        (
            "export(day)\n",
            "f <- function(x) x\nday <- eval(bquote(function(x) list(.(structure(1L, unit = 'day')), local(linkdep:::f(x)))))\n",
        ),
        (
            "importFrom(linkdep, day)\nexport(use)\n",
            "use <- function() day(2)\n",
        ),
    );
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    assert!(
        stderr.contains(
            "`linkdep::day` needs a code relocation but is not emitted as relocatable source"
        ),
        "{stderr}"
    );
}
