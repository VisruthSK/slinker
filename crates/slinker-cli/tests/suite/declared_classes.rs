use crate::common::{LinkedFixture, assert_success};

#[test]
fn a_declared_implicit_class_keeps_the_methods_r_dispatches_for_it() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            r#"
whole <- function(x) UseMethod("whole")
whole.numeric <- function(x) "numeric"
whole.default <- function(x) "default"
real <- function(x) UseMethod("real")
real.double <- function(x) "double"
real.default <- function(x) "default"
grid <- function(x) UseMethod("grid")
grid.character <- function(x) "character"
grid.default <- function(x) "default"
run <- function(count, amount, table) {
  declare(slinker(count = s3("integer"), amount = s3("numeric"), table = s3("matrix", "array")))
  c(whole(count), real(amount), grid(table))
}
"#,
        ),
        ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
    );
    assert_success(&fixture.build(), "build implicit class dispatch");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(1L, 2, matrix('a')), c('numeric', 'double', 'character')))",
    );
}

fn declared(body: &str) -> LinkedFixture {
    LinkedFixture::new(
        (
            "export(run)\n",
            &format!(
                "gen <- function(x) UseMethod('gen')\ngen.foo <- function(x) 'foo'\ngen.bar <- function(x) 'bar'\nrun <- function(x, y) {{ declare(slinker(x = s3('foo'))); {body}; gen(x) }}\n"
            ),
        ),
        ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
    )
}

#[test]
fn changing_the_class_of_a_declared_binding_blocks() {
    for body in [
        "class(x) <- 'bar'",
        "x <- y",
        "(function() class(x) <<- 'bar')()",
    ] {
        let fixture = declared(body);
        let result = fixture.build();
        assert!(!result.status.success(), "{body} was accepted");
        assert!(!fixture.output().exists());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains("changes after declare()"), "{stderr}");
    }
}

#[test]
fn changing_only_the_contents_of_a_declared_binding_builds() {
    let fixture = declared("x$field <- 1; attr(x, 'note') <- 'kept'");
    assert_success(&fixture.build(), "build changed contents");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(structure(list(), class = 'foo')), 'foo'))",
    );
}
