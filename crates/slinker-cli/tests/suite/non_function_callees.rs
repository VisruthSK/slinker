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
    let fixture =
        fixture("get <- NULL\nhidden <- function() 'found'\nrun <- function() get('hidden')()\n");
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'found'))");
}

#[test]
fn a_value_that_shares_a_function_name_can_still_be_read() {
    let fixture = fixture("paste <- 'value'\nrun <- function() paste(paste, 'read')\n");
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'value read'))");
}

#[test]
fn a_value_that_code_can_replace_blocks_calls_of_its_name() {
    for change in [
        "cat <<- function(...) NULL",
        "assign('cat', function(...) NULL, envir = environment(run))",
        "ns <- environment(run); ns$cat <- function(...) NULL",
    ] {
        let fixture = fixture(&format!(
            "cat <- NULL\n.onLoad <- function(libname, pkgname) {{ {change} }}\nrun <- function() cat('called\\n')\n"
        ));
        let result = fixture.build();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "{change} was accepted");
        assert!(
            stderr.contains("so slinker cannot tell which function `cat()` runs"),
            "{change}: {stderr}"
        );
    }
}

#[test]
fn a_load_hook_calls_the_base_function_behind_a_local_value() {
    for hook in [
        "function(libname, pkgname) { cat <- 'x'; cat('loaded\\n') }",
        "function(libname, pkgname) { show <- function(cat) cat('loaded\\n'); show('x') }",
        "function(libname, pkgname) for (cat in 1) cat('loaded\\n')",
        "function(libname, pkgname) { if (nzchar(libname)) cat <- function(...) NULL; cat('loaded\\n') }",
        "local({ cat <- 'x'; function(libname, pkgname) cat('loaded\\n') })",
        "function(libname, pkgname) { make <- function() NULL; cat <- make(); cat('loaded\\n') }",
    ] {
        let fixture = fixture(&format!(".onLoad <- {hook}\nrun <- function() 1\n"));
        let result = fixture.build();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "{hook} was accepted");
        assert!(
            stderr.contains("Linked load hook runs `cat`"),
            "{hook}: {stderr}"
        );
    }
}

#[test]
fn a_load_hook_may_call_its_own_function_named_like_a_base_one() {
    let fixture = fixture(
        ".onLoad <- function(libname, pkgname) { cat <- function(...) NULL; cat('quiet') }\nrun <- function() 1\n",
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 1))");
}

#[test]
fn a_function_that_belongs_to_base_can_call_its_own_functions() {
    let fixture = fixture("fold <- base::Reduce\nrun <- function() fold(`+`, 1:3)\n");
    let stderr = String::from_utf8_lossy(&fixture.build().stderr).into_owned();
    assert!(!stderr.contains("worker package index failed"), "{stderr}");
}

#[test]
fn a_local_that_always_holds_a_function_may_share_a_base_name() {
    let fixture = fixture(
        "run <- function(own = TRUE) {\n  deparse <- if (own) function(x) 'own' else base::deparse\n  deparse(1)\n}\n",
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'own'))");
}

#[test]
fn a_load_hook_that_holds_a_base_function_under_its_own_name_still_runs_it() {
    for held in [
        "base::cat",
        "if (nzchar(libname)) function(...) NULL else base::cat",
    ] {
        let fixture = fixture(&format!(
            ".onLoad <- function(libname, pkgname) {{ cat <- {held}; cat('loaded\\n') }}\nrun <- function() 1\n"
        ));
        let result = fixture.build();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "{held} was accepted");
        assert!(
            stderr.contains("Linked load hook runs `cat`"),
            "{held}: {stderr}"
        );
    }
}
