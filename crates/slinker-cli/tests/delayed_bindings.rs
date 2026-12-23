mod common;

use common::{LinkedFixture, assert_success};

#[test]
fn delayed_bindings_run_when_first_used_as_in_the_original() {
    let fixture = LinkedFixture::new(
        (
            "importFrom(tools, toTitleCase)\nexport(setting, title, untouched)\n",
            r#"
            delayedAssign("setting", Sys.getenv("SLINKER_DELAYED", "unset"))
            delayedAssign("titled", helper(toTitleCase("word")))
            delayedAssign("untouched", stop("forced early"))
            helper <- function(x) paste(x, "helped")
            title <- function() titled
            "#,
        ),
        (
            "importFrom(linkdep, setting, untouched)\nexport(run, touch)\n",
            r#"
            delayedAssign("own", Sys.getenv("SLINKER_DELAYED", "unset"))
            run <- function() c(setting, linkdep::title(), own)
            touch <- function() untouched
            "#,
        ),
    );
    assert_success(&fixture.build(), "build delayed bindings");
    let behavior = "library(linkroot); Sys.setenv(SLINKER_DELAYED = 'first'); stopifnot(identical(run(), c('first', 'Word helped', 'first'))); Sys.setenv(SLINKER_DELAYED = 'second'); stopifnot(identical(run(), c('first', 'Word helped', 'first')), identical(tryCatch(touch(), error = conditionMessage), 'forced early'))";
    fixture.assert_behavior(behavior);
}

#[test]
fn delayed_bindings_that_use_their_own_frame_block() {
    for expression in [
        "{ value <- 3; value + 1 }",
        "environment()",
        "assign('other', 1)",
    ] {
        let fixture = LinkedFixture::new(
            (
                "export(read)\n",
                &format!("delayedAssign('lazy', {expression})\nread <- function() lazy\n"),
            ),
            ("export(run)\n", "run <- function() linkdep::read()\n"),
        );
        let result = fixture.build();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "{expression} was accepted");
        assert!(
            stderr.contains("DelayedBinding in linkdep::lazy"),
            "{expression}: {stderr}"
        );
        assert!(!fixture.output().exists());
    }
}
