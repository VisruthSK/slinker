use crate::common::{LinkedFixture, assert_success};

fn fixture(functions: &str, hook: &str) -> LinkedFixture {
    LinkedFixture::new(
        (
            "export(run)\n",
            &format!(
                "state <- new.env()\nstate$changed <- FALSE\nloud <- function() cat('loud\\n')\nset <- function() Sys.setenv(SLINKER_TRACE = 'set')\n{functions}\n.onLoad <- function(libname, pkgname) {{ {hook} }}\nrun <- function() state$seen\n"
            ),
        ),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    )
}

fn assert_accepted(functions: &str, hook: &str, seen: &str) {
    let fixture = fixture(functions, hook);
    assert_success(&fixture.build(), hook);
    let behavior = format!("stopifnot(identical(linkroot::use(), {seen}))");
    fixture.assert_original_behavior(&behavior);
    fixture.assert_generated_behavior_in_every_state(&behavior);
}

fn assert_blocks(functions: &str, hook: &str, reason: &str) {
    let fixture = fixture(functions, hook);
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "{hook} was accepted");
    assert!(!fixture.output().exists());
    assert!(stderr.contains(reason), "{hook}: {stderr}");
}

const RUNS_CAT: &str = "Linked load hook runs `cat`";
const SETS_VARIABLE: &str = "Linked load hook runs `Sys.setenv`";

#[test]
fn only_the_branch_a_hook_can_take_runs() {
    let choose = "choose <- function(noisy = FALSE) if (noisy) loud() else state$seen <- 'quiet'";
    assert_accepted(choose, "choose()", "'quiet'");
    assert_accepted(choose, "choose(noisy = 1 > 2)", "'quiet'");
    assert_blocks(choose, "choose(noisy = TRUE)", RUNS_CAT);
    assert_blocks(choose, "choose(noisy = interactive())", RUNS_CAT);
    assert_blocks(
        choose,
        "choose(nzchar(Sys.getenv('SLINKER_TRACE')))",
        RUNS_CAT,
    );
}

#[test]
fn a_default_argument_runs_only_when_something_reads_it() {
    let read = "read <- function(x, y = loud()) if (x) state$seen <- 'unread' else y";
    assert_accepted(read, "read(TRUE)", "'unread'");
    assert_blocks(read, "read(FALSE)", RUNS_CAT);
}

#[test]
fn a_function_runs_only_when_something_calls_it() {
    assert_accepted("", "state$later <- loud; state$seen <- 'kept'", "'kept'");
    assert_blocks("", "state$later <- loud; state$later()", RUNS_CAT);
    assert_blocks(
        "",
        "tools <- list(first = loud); tools[['first']]()",
        RUNS_CAT,
    );
    assert_blocks("", "lapply(list(1), function(x) loud())", RUNS_CAT);
}

#[test]
fn a_stored_flag_is_known_only_until_something_changes_it() {
    let check = "check <- function() if (state$changed) loud() else state$seen <- 'unchanged'";
    assert_accepted(check, "check()", "'unchanged'");
    assert_blocks(check, "state$changed <- TRUE; check()", RUNS_CAT);
    assert_blocks(
        check,
        "assign(Sys.getenv('SLINKER_TRACE', 'changed'), TRUE, envir = state); check()",
        RUNS_CAT,
    );
    assert_blocks(
        check,
        "local(changed <- TRUE, envir = state); check()",
        RUNS_CAT,
    );
}

#[test]
fn an_unset_option_uses_its_default_and_a_set_one_its_value() {
    let read = "read <- function() if (isTRUE(getOption('linkdep.loud', FALSE))) loud() else state$seen <- 'default'";
    assert_accepted(read, "read()", "'default'");
    assert_blocks(read, "options(linkdep.loud = TRUE); read()", RUNS_CAT);
}

#[test]
fn a_method_runs_when_the_hook_can_hold_an_object_of_its_class() {
    let methods = "registerS3method('format', 'noisy', function(x, ...) loud())";
    assert_accepted(
        "",
        &format!("{methods}; state$seen <- format('plain')"),
        "'plain'",
    );
    assert_blocks(
        "",
        &format!("{methods}; format(structure('x', class = 'noisy'))"),
        RUNS_CAT,
    );
    assert_blocks(
        "",
        &format!(
            "{methods}; options(linkdep.value = structure('x', class = 'noisy')); format(getOption('linkdep.value'))"
        ),
        RUNS_CAT,
    );
}

#[test]
fn an_object_known_only_by_some_of_its_classes_may_have_the_others() {
    let object = "list(list(list(list(list(structure(1, class = c('first', 'second')))))))[[1]][[1]][[1]][[1]][[1]]";
    let generic = "describe <- function(x) UseMethod('describe')";
    let asks = |class: &str| {
        format!("{generic}\ndescribe.second <- function(x) if (inherits(x, '{class}')) loud()")
    };
    assert_blocks(&asks("first"), &format!("describe({object})"), RUNS_CAT);
    assert_blocks(&asks("second"), &format!("describe({object})"), RUNS_CAT);
    let next = |class: &str| {
        format!(
            "{generic}\ndescribe.first <- function(x) NextMethod()\ndescribe.{class} <- function(x) loud()\ndescribe.default <- function(x) state$seen <- 'default'"
        )
    };
    assert_blocks(&next("second"), &format!("describe({object})"), RUNS_CAT);
    assert_accepted(&next("other"), &format!("describe({object})"), "'default'");
}

#[test]
fn a_method_finds_the_function_that_called_its_generic() {
    let mark = "mark <- function(x) UseMethod('mark')\nmark.first <- function(x) NextMethod()\nmark.second <- function(x) if (parent.frame()$quiet) state$seen <- 'found' else loud()";
    let call = "mark(structure(1, class = c('first', 'second')))";
    assert_accepted(mark, &format!("quiet <- TRUE; {call}"), "'found'");
    assert_blocks(mark, &format!("quiet <- FALSE; {call}"), RUNS_CAT);
    let write = "mark <- function(x) UseMethod('mark')\nmark.first <- function(x) NextMethod()\nmark.second <- function(x) assign('found', TRUE, envir = parent.frame())";
    assert_blocks(
        write,
        &format!("found <- FALSE; {call}; if (found) loud()"),
        RUNS_CAT,
    );
}

#[test]
fn a_method_defined_where_the_generic_is_called_runs() {
    let describe = "describe <- function(x) UseMethod('describe')\ndescribe.default <- function(x) state$seen <- 'default'";
    let call = "describe(structure(1, class = 'local'))";
    assert_blocks(
        describe,
        &format!("describe.local <- function(x) loud(); {call}"),
        RUNS_CAT,
    );
    assert_accepted(
        describe,
        &format!("describe.other <- function(x) loud(); {call}"),
        "'default'",
    );
}

#[test]
fn the_next_method_of_a_base_generic_runs_only_methods_the_object_can_have() {
    let methods = "registerS3method('[', 'mine', function(x, i) { class(x) <- NULL; loud(); x })";
    let subset =
        |object: &str| format!("{methods}; state$seen <- length(unclass(({object})[1:2]))");
    assert_accepted(
        "",
        &subset("as.Date(Sys.getenv('SLINKER_TRACE', '2020-01-01')) + 0:3"),
        "2L",
    );
    assert_blocks(
        "",
        &subset("structure(1:3, class = c('Date', 'mine'))"),
        RUNS_CAT,
    );
    assert_blocks(
        "",
        &subset(
            "list(list(list(list(list(structure(1:3, class = c('Date', 'mine')))))))[[1]][[1]][[1]][[1]][[1]]",
        ),
        RUNS_CAT,
    );
}

#[test]
fn an_effect_behind_what_base_r_reads_from_the_session_still_blocks() {
    for condition in [
        "isatty(stdout())",
        "nzchar(Sys.getenv('SLINKER_TRACE'))",
        "file.exists('slinker')",
        "Sys.getpid() > 1",
        "nchar(getwd()) > 3",
    ] {
        assert_blocks("", &format!("if ({condition}) set()"), SETS_VARIABLE);
    }
}

#[test]
fn a_constant_call_that_warns_is_reported() {
    assert_blocks("", "state$seen <- sqrt(-1)", "Linked load hook runs");
}

#[test]
fn effects_before_an_uncaught_error_do_not_count_and_cleanup_does() {
    let reject =
        "reject <- function(bad = FALSE) { if (bad) { set(); stop('bad') }; state$seen <- 'fine' }";
    assert_accepted(
        reject,
        "reject(nzchar(Sys.getenv('SLINKER_NEVER_SET')))",
        "'fine'",
    );
    assert_blocks(
        reject,
        "try(reject(nzchar(Sys.getenv('SLINKER_TRACE'))), silent = TRUE)",
        SETS_VARIABLE,
    );
    assert_blocks(
        "reject <- function(bad) { if (bad) { on.exit(set()); stop('bad') }; state$seen <- 'fine' }",
        "reject(nzchar(Sys.getenv('SLINKER_TRACE')))",
        SETS_VARIABLE,
    );
    assert_blocks(
        "reject <- function(bad) if (bad) tryCatch(stop('bad'), finally = set())",
        "reject(nzchar(Sys.getenv('SLINKER_TRACE')))",
        SETS_VARIABLE,
    );
}

#[test]
fn a_function_that_never_returns_is_not_entered_unless_something_can_catch_it() {
    let clean = "clean <- function() { on.exit(loud()); NULL }";
    let fails = format!(
        "{clean}\nfail <- function(m) {{ clean(); if (m == 'again') fail('once'); stop(m) }}\nreject <- function(m) {{ text <- paste('refused', m); fail(text) }}"
    );
    let fails = fails.as_str();
    let when_set =
        |code: &str| format!("state$seen <- 1; if (nzchar(Sys.getenv('SLINKER_TRACE'))) {code}");
    for call in ["fail('refused')", "reject('this')"] {
        assert_accepted(fails, &when_set(call), "1");
        let fixture = fixture(fails, &when_set(call));
        assert_success(&fixture.build(), call);
        let behavior = "Sys.setenv(SLINKER_TRACE = 'set'); message <- tryCatch({ loadNamespace('linkroot'); 'loaded' }, error = conditionMessage); stopifnot(grepl('refused', message))";
        fixture.assert_original_behavior(behavior);
        fixture.assert_generated_behavior_in_every_state(behavior);
    }
    for survived in [
        "try(fail('no'))",
        "tryCatch(fail('no'), error = function(e) NULL)",
        "withCallingHandlers(fail('no'), error = function(e) NULL)",
        "withRestarts(fail('no'), go = function() NULL)",
        "{ leave <- function() { on.exit(loud()); fail('no') }; leave() }",
        "{ leave <- function() fail(return(1)); leave() }",
        "{ pass <- function(...) fail(...); leave <- function() pass(return(1)); leave() }",
    ] {
        assert_blocks(fails, &when_set(survived), RUNS_CAT);
    }
    for seems_to_fail in [
        "fail <- function(m) { clean(); if (m == 'no') return(1); stop(m) }",
        "fail <- function(m) { stop <- function(m) NULL; clean(); stop(m) }",
        "stop <- function(m) NULL\nfail <- function(m) { clean(); stop(m) }",
        "fail <- function(m) { clean(); if (m == 'no') fail('again') else 1 }",
    ] {
        assert_blocks(
            &format!("{clean}\n{seems_to_fail}"),
            &when_set("fail('no')"),
            RUNS_CAT,
        );
    }
}

#[test]
fn a_function_that_can_be_made_to_return_from_outside_is_entered() {
    let clean = "clean <- function() { on.exit(loud()); NULL }";
    let when_set = |code: &str| {
        format!("state$seen <- 1; if (nzchar(Sys.getenv('SLINKER_TRACE'))) {{ {code} }}")
    };
    assert_accepted(
        &format!(
            "{clean}\nfail <- function(m) {{ tryCatch(clean(), error = identity); message(m); stop(m) }}"
        ),
        &when_set("fail('no')"),
        "1",
    );
    let leave =
        "leave <- function(frame) { delayedAssign('gone', return(NULL), eval.env = frame); gone }";
    for fail in [
        "fail <- function(m) { leave(environment()); stop(m) }",
        "run <- function(f, frame) f(frame)\nfail <- function(m) { run(leave, environment()); stop(m) }",
        "fail <- function(m) { leave <- function(frame) { delayedAssign('gone', return(NULL), eval.env = frame); gone }; leave(environment()); stop(m) }",
        "inner <- function(m) stop(m)\nfail <- function(m) { leave(environment()); inner(m) }",
    ] {
        assert_blocks(
            &format!("{leave}\n{fail}"),
            &when_set("fail('no'); loud()"),
            RUNS_CAT,
        );
    }
    for (fail, call) in [
        (
            "fail <- function(f, frame) { f(frame); stop('no') }",
            "pass <- function() fail(leave, environment()); pass(); loud()",
        ),
        (
            "fail <- function(f) { f(); stop('no') }",
            "pass <- function() { frame <- environment(); throw <- function() { delayedAssign('gone', return(NULL), frame, frame); gone }; fail(throw) }; pass(); loud()",
        ),
    ] {
        assert_blocks(&format!("{leave}\n{fail}"), &when_set(call), RUNS_CAT);
    }
}

fn steps(last: &str) -> String {
    let steps = (0..8).map(|depth| {
        let call = format!("step{}(); ", depth + 1);
        format!("step{depth} <- function() {{ {} }}\n", call.repeat(4))
    });
    steps.chain([last.to_owned()]).collect()
}

#[test]
fn a_hook_of_many_repeated_calls_is_traced_to_its_end() {
    assert_accepted(
        &steps("step8 <- function() state$seen <- 'done'"),
        "step0()",
        "'done'",
    );
    assert_blocks(
        &steps("step8 <- function() loud()"),
        "step0()",
        "through .onLoad > step0 > step1",
    );
}

#[test]
fn a_recursion_and_a_growing_value_are_traced_to_their_end() {
    let count = "count <- function(n, text) if (n > 20) state$seen <- nchar(text) else count(n + 1, paste0(text, 'a'))";
    assert_accepted(count, "count(1, '')", "20L");
    let grow = "grow <- function() { held <- list(); for (i in 1:30) held <- list(held, i); state$seen <- length(held) }";
    assert_accepted(grow, "grow()", "2L");
    let noisy = "count <- function(n) if (n > 20) loud() else count(n + 1)";
    assert_blocks(noisy, "count(1)", RUNS_CAT);
}

#[cfg(feature = "profile")]
#[test]
fn a_function_that_calls_itself_inside_an_argument_is_traced_to_its_end() {
    let shorten =
        "shorten <- function(x) if (nchar(x) > 3) shorten(substr(x, 2, nchar(x)))[1] else x";
    let given = "Sys.getenv('SLINKER_TRACE', 'abcde')";
    assert_accepted(shorten, &format!("state$seen <- shorten({given})"), "'cde'");
    assert_accepted(
        "",
        &format!("state$seen <- gsub('a', 'b', {given})"),
        "'bbcde'",
    );
    assert_blocks(
        "end <- function(x) if (nchar(x) > 3) end(substr(x, 2, nchar(x)))[1] else loud()",
        &format!("end({given})"),
        RUNS_CAT,
    );
}

#[test]
fn a_function_is_traced_once_for_each_set_of_inputs() {
    let functions = format!(
        "{}wrap <- function(x) keep(x)\nkeep <- function(x) state$seen <- x\n",
        steps("step8 <- function() NULL\n")
    );
    let calls = "wrap('a'); ".repeat(20) + &"wrap('b'); ".repeat(20);
    let fixture = fixture(&functions, &format!("step0(); {calls}"));
    let trace = fixture.output().with_extension("json");
    let result = fixture.build_with_variable("SLINKER_LOAD_TRACE", &trace);
    assert_success(&result, "the repeated calls");
    let trace = std::fs::read_to_string(trace).expect("the load trace");
    let trace: serde_json::Value = serde_json::from_str(&trace).expect("the load trace as JSON");
    let count = |field: &str| trace[field].as_u64().expect("a count");
    assert_eq!(count("distinct_inputs"), 14);
    assert!(count("runs") <= 3 * count("distinct_inputs"), "{trace}");
}

#[test]
fn an_idempotent_function_may_repeat_its_effects() {
    let declared = "declare(slinker(.onLoad = idempotent()))";
    assert_accepted(
        "",
        &format!("{declared}; set(); state$seen <- Sys.getenv('SLINKER_TRACE')"),
        "'set'",
    );
    assert_accepted(
        "mark <- function() { declare(slinker(mark = idempotent())); set() }",
        "mark(); state$seen <- 'marked'",
        "'marked'",
    );
}

#[test]
fn an_idempotent_function_that_always_prints_is_contradicted() {
    assert_blocks(
        "",
        "declare(slinker(.onLoad = idempotent())); loud()",
        "declared `idempotent()` always runs `cat`",
    );
}

#[test]
fn an_idempotent_function_covers_only_its_own_calls() {
    assert_blocks(
        "mark <- function() { declare(slinker(mark = idempotent())); set() }",
        "mark(); Sys.setenv(SLINKER_OTHER = 'set')",
        SETS_VARIABLE,
    );
    assert_blocks(
        "probe <- function() { declare(slinker(probe = idempotent())); eval(parse(text = Sys.getenv('SLINKER_CODE', 'FALSE'))) }",
        "if (isTRUE(probe())) set()",
        SETS_VARIABLE,
    );
}

#[test]
fn an_idempotent_declaration_names_a_function_of_its_package() {
    assert_blocks(
        "",
        "declare(slinker(missing_function = idempotent())); state$seen <- 1",
        "`missing_function` is declared `idempotent()`",
    );
}
