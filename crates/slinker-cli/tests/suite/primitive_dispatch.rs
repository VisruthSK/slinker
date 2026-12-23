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
is.na.missing <- function(x) TRUE
Ops.first <- function(e1, e2) "first"
Ops.second <- function(e1, e2) "second"
chooseOpsMethod.second <- function(x, y, mx, my, cl, reverse) TRUE
run <- function(crossed, grouped, measured, labelled, missing, first, second) {
  named <- 1
  names(named) <- labelled
  list(crossprod(crossed), tcrossprod(grouped, grouped), seq_along(measured), names(named), anyNA(missing), anyNA(list(missing), recursive = TRUE), first == second)
}
"#,
        ),
        ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
    );
    assert_success(&fixture.build(), "build primitive dispatch");
    fixture.assert_behavior(
        "make <- function(class) structure(1, class = class); stopifnot(identical(linkroot::use(make('crossed'), make('grouped'), make('measured'), make('labelled'), make('missing'), make('first'), make('second')), list('crossprod', 'matrixOps', 1:3, 'label', TRUE, TRUE, 'second')))",
    );
}
