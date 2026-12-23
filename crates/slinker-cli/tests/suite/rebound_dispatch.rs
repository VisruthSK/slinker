use crate::common::{LinkedFixture, assert_success};

#[test]
fn a_generic_that_rebinds_its_dispatch_object_keeps_every_method() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            r#"
replaced <- function(x) {
  class(x) <- "bar"
  UseMethod("replaced", x)
}
replaced.foo <- function(x) "foo"
replaced.bar <- function(x) "bar"
run <- function(x) {
  declare(slinker(x = s3("foo")))
  replaced(x)
}
"#,
        ),
        ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
    );
    assert_success(&fixture.build(), "build rebound dispatch");
    fixture
        .assert_behavior("stopifnot(identical(linkroot::use(structure(1, class = 'foo')), 'bar'))");
}

#[test]
fn a_method_that_replaces_its_dispatch_class_blocks() {
    for body in [
        ".Class <- 'bar'; NextMethod()",
        ".Class <- 'bar'; base::NextMethod()",
        ".Class[1] <- 'bar'; NextMethod()",
    ] {
        let fixture = LinkedFixture::new(
            (
                "export(run)\n",
                &format!(
                    r#"
gen <- function(x) UseMethod("gen")
gen.foo <- function(x) {{ {body} }}
gen.bar <- function(x) "bar"
gen.default <- function(x) "default"
run <- function(x) {{
  declare(slinker(x = s3("foo")))
  gen(x)
}}
"#
                ),
            ),
            ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
        );
        let result = fixture.build();
        assert!(!result.status.success(), "{body} was accepted");
        assert!(!fixture.output().exists());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("changes which method NextMethod()"),
            "{stderr}"
        );
    }
}
