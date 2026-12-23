use crate::common::{LinkedFixture, assert_success};

fn fixture(code: &str) -> LinkedFixture {
    LinkedFixture::new(
        ("export(run)\n", code),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    )
}

#[test]
fn a_load_hook_calls_the_base_function_behind_a_value_of_the_same_name() {
    for value in ["NULL", "'text'", "new.env()"] {
        let fixture = fixture(&format!(
            "cat <- {value}\n.onLoad <- function(libname, pkgname) cat('loaded\\n')\nrun <- function() 1\n"
        ));
        let result = fixture.build();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "{value} was accepted");
        assert!(
            stderr.contains("Linked load hook runs `cat`"),
            "{value}: {stderr}"
        );
    }
}

#[test]
fn a_lookup_by_name_behind_a_value_keeps_the_function_it_finds() {
    let fixture = fixture(
        "match.fun <- NULL\nhidden <- function() 'found'\nrun <- function() match.fun('hidden')()\n",
    );
    let result = fixture.build();
    if result.status.success() {
        fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'found'))");
    }
}

#[test]
fn a_value_that_shares_a_function_name_can_still_be_read() {
    let fixture = fixture("paste <- 'value'\nrun <- function() paste(paste, 'read')\n");
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'value read'))");
}
