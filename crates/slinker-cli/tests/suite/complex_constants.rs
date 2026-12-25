use crate::common::{LinkedFixture, assert_success};

#[test]
fn functions_with_complex_constants_keep_their_code() {
    let fixture = LinkedFixture::new(
        (
            "export(turn, body_of)\n",
            "turn <- function(x) { step <- function(y) y * 1i; c(step(x), x + 0+2i, -1i, 1e-20i) }\nbody_of <- function() body(turn)\n",
        ),
        (
            "export(use, code, own)\n",
            "use <- function(x) linkdep::turn(x)\ncode <- function() linkdep::body_of()\nown <- function(x) c(x * 1i, linkdep::turn(x)[[1]] + 2i)\n",
        ),
    );
    assert_success(&fixture.build(), "build functions with complex constants");
    fixture.assert_behavior(
        "library(linkroot); stopifnot(\
         identical(use(3), c(3i, 3 + 2i, -1i, 1e-20i)), \
         identical(code(), quote({ step <- function(y) y * 1i; c(step(x), x + 0+2i, -1i, 1e-20i) })), \
         identical(own(2), c(2i, 4i)))",
    );
}
