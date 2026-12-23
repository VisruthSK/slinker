use crate::common::{LinkedFixture, assert_success};

#[test]
fn primitives_keep_every_lexical_method_r_dispatches_for_them() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            r#"
crossprod.crossed <- function(x, y = NULL, ...) "crossprod"
matrixOps.grouped <- function(x, y) "matrixOps"
length.measured <- function(x) 3L
as.character.labelled <- function(x, ...) "label"
run <- function(crossed, grouped, measured, labelled) {
  named <- 1
  names(named) <- labelled
  list(crossprod(crossed), tcrossprod(grouped, grouped), seq_along(measured), names(named))
}
"#,
        ),
        ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
    );
    assert_success(&fixture.build(), "build primitive dispatch");
    fixture.assert_behavior(
        "make <- function(class) structure(1, class = class); stopifnot(identical(linkroot::use(make('crossed'), make('grouped'), make('measured'), make('labelled')), list('crossprod', 'matrixOps', 1:3, 'label')))",
    );
}
