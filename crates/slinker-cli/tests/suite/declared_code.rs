use crate::common::{LinkedFixture, assert_success};

fn linked(run: &str, root: &str) -> LinkedFixture {
    LinkedFixture::new(
        (
            "export(run, helper)\n",
            &format!("{run}\nhelper <- function(x) paste('helped', x)\n"),
        ),
        ("export(use)\nimportFrom(linkdep, run, helper)\n", root),
    )
}

fn assert_blocks(fixture: &LinkedFixture, reason: &str) {
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    assert!(stderr.contains(reason), "{stderr}");
}

const CALLER: &str = "use <- function(x) { double <- function(y) y * 2; run('double(x)') }\n";

#[test]
fn code_declared_as_evaluated_in_an_environment_builds() {
    for run in [
        "run <- function(text, envir = parent.frame()) { expr <- parse(text = text, keep.source = FALSE); declare(slinker(expr = evaluated_in(envir))); eval(expr, envir = envir) }",
        "run <- function(text, envir = parent.frame()) { declare(slinker(text = evaluated_in(envir))); eval(parse(text = text, keep.source = FALSE), envir) }",
    ] {
        let fixture = linked(run, CALLER);
        assert_success(&fixture.build(), "build declared evaluation");
        fixture.assert_behavior("stopifnot(identical(linkroot::use(3), 6))");
    }
}

#[test]
fn a_declaration_covers_only_its_code_in_its_environment() {
    for body in [
        "eval(expr, envir)",
        "declare(slinker(expr = evaluated_in(envir))); eval(expr)",
        "declare(slinker(expr = evaluated_in(envir))); eval(expr, other)",
        "declare(slinker(expr = evaluated_in(envir))); eval(text, envir)",
    ] {
        let fixture = linked(
            &format!(
                "run <- function(text, envir = parent.frame(), other = envir) {{ expr <- parse(text = text); {body} }}"
            ),
            CALLER,
        );
        assert_blocks(
            &fixture,
            "executable code and environment are not established",
        );
    }
}

fn glue(parameters: &str, text: &str, declared: &str) -> String {
    format!(
        "run <- function({parameters}, .envir = parent.frame()) {{\n  declare(slinker({declared} = evaluated_as_glue_in(.envir)))\n  fill({text}, .envir)\n}}\nfill <- function(text, envir) {{\n  declare(slinker(code = evaluated_in(envir)))\n  code <- gsub('^[^{{]*[{{]|[}}][^}}]*$', '', text)\n  paste0(sub('[{{].*$', '', text), eval(parse(text = code), envir))\n}}"
    )
}

fn message_glue() -> String {
    glue("message", "message", "message")
}

#[test]
fn functions_named_in_literal_glue_text_are_kept() {
    for (glue, root) in [
        (
            message_glue(),
            "use <- function(x) run('value: {own(helper(x))}')\n",
        ),
        (
            glue("...", "paste0(...)", "..."),
            "use <- function(x) run('value: ', '{own(helper(x))}')\n",
        ),
        (
            message_glue(),
            "use <- function(x) say('value: {own(helper(x))}', environment())\nsay <- function(text, frame) run(text, .envir = frame)\n",
        ),
        (
            message_glue(),
            "use <- function(x) { text <- paste0('value: ', '{own(helper(x))}'); run(text) }\n",
        ),
        (
            message_glue(),
            "use <- function(x) say('value: {own(helper(x))}')\nsay <- function(text, frame = parent.frame()) run(text, .envir = frame)\n",
        ),
        (
            message_glue(),
            "use <- function(x) say('value: {own(helper(x))}')\nsay <- function(text) run(text, .envir = parent.frame())\n",
        ),
    ] {
        let fixture = linked(
            &glue,
            &format!("{root}own <- function(x) paste('own', x)\n"),
        );
        assert_success(&fixture.build(), root);
        fixture.assert_behavior("stopifnot(identical(linkroot::use('a'), 'value: own helped a'))");
    }
}

#[test]
fn glue_code_beyond_names_and_calls_to_package_functions_blocks() {
    for code in [
        "get(\"helper\")(x)",
        "do.call(\"helper\", list(x))",
        "sapply(x, \"helper\")",
        "format(x)",
        "environmentName(topenv())",
        "loadedNamespaces()",
        "helper <<- 1",
        "requireNamespace(\"linkdep\")",
        "apply_to(get, \"helper\")",
        "(function() helper(x))()",
        "double(x)",
        "x$y",
        "?get(\"helper\")",
    ] {
        let root = format!(
            "use <- function(x) {{ double <- function(y) y; run('value: {{{code}}}') }}\napply_to <- function(f, x) f(x)\n"
        );
        assert_blocks(
            &linked(&message_glue(), &root),
            "text that does more than name values",
        );
    }
}

#[test]
fn a_call_in_glue_text_counts_as_a_call_slinker_cannot_see_through() {
    let fixture = linked(
        &message_glue(),
        "use <- function(x) { look('own'); run('value: {look(\"helper\")(x)}'); run('value: {look(\"helper\")}') }\nlook <- function(name) get(name)\nown <- function(x) x\n",
    );
    assert_blocks(&fixture, "get() looks up a name");
}

#[test]
fn glue_text_evaluated_outside_the_frame_it_is_written_in_blocks() {
    for root in [
        "use <- function(e) run('value: {helper(1)}', .envir = e)\n",
        "use <- function(x) run('value: {helper(x)}', .envir = new.env())\n",
        "use <- function(x) run('value: {helper(x)}', .envir = parent.frame())\n",
        "use <- function(x) say('value: {helper(x)}')\nsay <- function(text) run(text)\n",
        "use <- function(x) say(frame = environment())\nsay <- function(text = 'value: {helper(x)}', frame) run(text, .envir = frame)\n",
        "use <- function(x) say('value: {helper(x)}', environment())\nsay <- function(text, frame) { frame <- globalenv(); run(text, .envir = frame) }\n",
        "use <- function(x, ...) run('value: {helper(x)}', ...)\n",
    ] {
        assert_blocks(
            &linked(&message_glue(), root),
            "code inside `{}` can come from",
        );
    }
}

#[test]
fn text_without_code_builds_in_any_environment() {
    let fixture = linked(
        &message_glue(),
        "use <- function(e) paste(run('value: {1}', .envir = e), helper('a'))\n",
    );
    assert_success(&fixture.build(), "build text without names");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(new.env()), 'value: 1 helped a'))");
}

#[test]
fn unknown_values_in_glue_text_are_not_code() {
    let fixture = linked(
        &message_glue(),
        "use <- function(name) run('value: {name}')\n",
    );
    assert_success(&fixture.build(), "build an unknown value");
    fixture.assert_behavior("stopifnot(identical(linkroot::use('{stop()}'), 'value: {stop()}'))");
}

#[test]
fn glue_text_from_an_unknown_place_blocks() {
    for root in [
        "use <- function(x) run(x)\n",
        "use <- function(x) run(paste0('value: ', x))\n",
        "use <- function(x) run(paste0('value: {', 'x', '}'))\n",
        "use <- function(x) run(getOption('linkroot.text'))\n",
        "use <- function(x) run(text)\ntext <- 'value: {x}'\n",
        "use <- function(x) run(sprintf('value: {%s}', 'x'))\n",
        "use <- function(x) say(x)\nsay <- function(text) run(text)\n",
        "use <- function(x) say(text = x)\nsay <- function(...) run(...)\n",
        "use <- function(x) { if (is.null(x)) x <- 'value: {x}'; run(x) }\n",
        "use <- function(x) vapply('value: {x}', run, '')\n",
        "use <- function(x) { inner <- function(text) run(text); inner('value: {x}') }\n",
    ] {
        assert_blocks(
            &linked(&message_glue(), root),
            "code inside `{}` can come from",
        );
    }
    let reexported = LinkedFixture::new(
        ("export(run)\n", &message_glue()),
        ("importFrom(linkdep, run)\nexport(run)\n", "unused <- 1\n"),
    );
    assert_blocks(&reexported, "code inside `{}` can come from");
}

#[test]
fn glue_text_that_names_a_linked_package_blocks() {
    for root in [
        "use <- function(x) run('value: {linkdep::helper(x)}')\n",
        "use <- function(x) run('value: {.val {linkdep:::helper(x)}}')\n",
        "use <- function(x) say('value: {linkdep::helper(x)}')\nsay <- function(text) run(text)\n",
        "use <- function(x) { text <- 'value: {linkdep::helper(x)}'; run(text) }\n",
    ] {
        assert_blocks(&linked(&message_glue(), root), "linkdep::helper");
    }
}

#[test]
fn a_malformed_code_declaration_blocks() {
    for value in [
        "evaluated_in()",
        "evaluated_in(parent.frame())",
        "evaluated_in(absent)",
        "evaluated_as_glue_in(text, envir)",
    ] {
        let fixture = linked(
            &format!(
                "run <- function(text, envir = parent.frame()) {{ declare(slinker(text = {value})); eval(parse(text = text), envir) }}"
            ),
            CALLER,
        );
        assert_blocks(&fixture, "declaration for `text` must be");
    }
}
