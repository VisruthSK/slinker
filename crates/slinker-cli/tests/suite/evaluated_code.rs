use crate::common::{LinkedFixture, assert_success};

#[test]
fn a_function_can_return_the_code_of_its_own_arguments() {
    let fixture = LinkedFixture::new(
        (
            "export(captured, qualified)\n",
            "label <- function(x) paste0('<', x, '>')
captured <- function(...) eval(substitute(alist(...)))
qualified <- function(...) base::eval(base::substitute(alist(...)))
",
        ),
        (
            "export(use, forwarded)\n",
            "use <- function() list(linkdep::captured(a = label('x'), stop('never run'), 3), linkdep::qualified(y + 1))
forwarded <- function(...) linkdep::captured(...)
",
        ),
    );
    assert_success(
        &fixture.build(),
        "build a function returning its own arguments",
    );
    let behavior = "library(linkroot); stopifnot(identical(use(), list(alist(a = label('x'), stop('never run'), 3), alist(y + 1))), identical(forwarded(b = label(1), z), alist(b = label(1), z)))";
    fixture.assert_behavior(behavior);
    fixture.assert_generated_behavior_in_every_state(behavior);
}

#[test]
fn other_code_given_to_eval_still_blocks() {
    let cases = [
        "function(...) eval(substitute(list(...)))",
        "function(...) eval(substitute(alist(...)), parent.frame())",
        "function(...) eval(substitute(alist(...), list(x = 1)))",
        "function(x, ...) eval(substitute(alist(x)))",
        "function(x, ...) eval(substitute(alist(..., x)))",
        "function(...) eval(quote(alist(...)))",
        "function(...) eval(bquote(alist(...)))",
        "function(alist, ...) eval(substitute(alist(...)))",
        "function(...) { alist <- list; eval(substitute(alist(...))) }",
        "function(...) { substitute <- function(x) x; eval(substitute(alist(...))) }",
        "function(...) eval.parent(substitute(alist(...)))",
        "function(...) { code <- eval(substitute(alist(...))); eval(code[[1]]) }",
    ];
    let code = cases
        .iter()
        .enumerate()
        .map(|(case, function)| format!("case{case} <- {function}\n"))
        .collect::<String>();
    let exports = (0..cases.len())
        .map(|case| format!("export(case{case})\n"))
        .collect::<String>();
    let calls = (0..cases.len())
        .map(|case| format!("linkdep::case{case}(1)"))
        .collect::<Vec<_>>();
    let fixture = LinkedFixture::new(
        (&exports, &code),
        (
            "export(use)\n",
            &format!("use <- function() list({})\n", calls.join(", ")),
        ),
    );
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    for (case, function) in cases.iter().enumerate() {
        assert!(
            stderr.lines().any(|line| {
                line.contains(&format!("linkdep::case{case}:"))
                    && line.contains("executable code and environment are not established")
            }),
            "{function} was accepted: {stderr}"
        );
    }
}
