use crate::common::{LinkedFixture, assert_success};

fn fixture(linked: &str) -> LinkedFixture {
    LinkedFixture::new(
        ("export(run)\n", linked),
        ("export(use)\n", "use <- function(...) linkdep::run(...)\n"),
    )
}

#[test]
fn a_removed_local_uncovers_the_namespace_binding() {
    let fixture = fixture(
        r#"
called <- function() "namespace"
value <- "namespace"
listed <- "namespace"
looped <- "namespace"
run <- function() {
  called <- function() "local"
  value <- "local"
  listed <- "local"
  rm(called, "value")
  rm(list = c("listed"))
  seen <- character()
  for (turn in 1:2) {
    if (turn == 1) looped <- "local"
    seen <- c(seen, looped)
    if (turn == 1) rm(looped)
  }
  c(called(), value, listed, seen)
}
"#,
    );
    assert_success(&fixture.build(), "build removed locals");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(), c('namespace', 'namespace', 'namespace', 'local', 'namespace')))",
    );
}

#[test]
fn every_spelling_of_a_removal_uncovers_the_namespace_binding() {
    let removals = [
        "e <- environment(); rm('NAME', envir = e)",
        "rm('NAME', envir = sys.frame(sys.nframe()))",
        "rm('NAME', pos = environment())",
        "rm('NAME', pos = -1)",
        "g <- function() rm(NAME, inherits = TRUE); g()",
        "r <- rm; r(NAME)",
        "r <- base::remove; r(NAME)",
        "do.call(rm, list('NAME'))",
        "do.call('rm', list(list = 'NAME', envir = environment()))",
    ];
    let mut linked = String::new();
    let mut calls = Vec::new();
    for (index, removal) in removals.iter().enumerate() {
        let name = format!("fn{index}");
        let removal = removal.replace("NAME", &name);
        linked.push_str(&format!(
            "{name} <- function() 'namespace'\nrun{index} <- function() {{ {name} <- function() 'local'; {removal}; {name}() }}\n"
        ));
        calls.push(format!("run{index}()"));
    }
    linked.push_str(
        "late <- function() 'namespace'\nmake <- function() { late <- function() 'local'; on.exit(rm(late)); function() late() }\n",
    );
    calls.push("make()()".to_owned());
    linked.push_str(&format!("run <- function() c({})\n", calls.join(", ")));
    let fixture = fixture(&linked);
    assert_success(&fixture.build(), "build every removal");
    fixture.assert_behavior(&format!(
        "stopifnot(identical(linkroot::use(), rep('namespace', {})))",
        calls.len()
    ));
}

#[test]
fn a_removed_local_uncovers_an_imported_binding() {
    let fixture = LinkedFixture::new(
        ("export(shared)\n", "shared <- function() 'imported'\n"),
        (
            "importFrom(linkdep, shared)\nexport(use)\n",
            "use <- function() {\n  shared <- function() 'local'\n  rm(shared)\n  tryCatch(shared(), error = function(e) 'removed')\n}\n",
        ),
    );
    assert_success(&fixture.build(), "build an uncovered import");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'imported'))");
}

#[test]
fn removing_a_computed_local_name_blocks() {
    let fixture = fixture(
        "value <- 'namespace'\nrun <- function(name) { value <- 'local'; rm(list = name); value }\n",
    );
    let result = fixture.build();
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("removes local names computed at run time"),
        "{stderr}"
    );
}

#[test]
fn removing_a_computed_name_from_another_environment_builds() {
    let fixture = fixture(
        "store <- new.env()\nrun <- function(name) { assign('kept', 1, envir = store); rm(list = name, envir = store); length(ls(store)) }\n",
    );
    assert_success(&fixture.build(), "build removal from a private environment");
    fixture.assert_behavior("stopifnot(identical(linkroot::use('kept'), 0L))");
}

#[test]
fn a_helper_that_removes_from_the_frame_it_is_given_uncovers_the_namespace_binding() {
    let fixture = fixture(
        "fn <- function() 'namespace'\ndrop <- function(frame) rm('fn', envir = frame)\nrun <- function() { fn <- function() 'local'; drop(environment()); fn() }\n",
    );
    assert_success(&fixture.build(), "build removal through a helper");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'namespace'))");
}

#[test]
fn a_helper_may_change_an_environment_that_is_not_a_frame() {
    let fixture = fixture(
        r#"
put <- function(store, value) store$value <- value
label <- function(frame, parts) { parts$label <- class(frame); parts$label }
make <- function() { self <- environment(); self$count <- 1; return(self) }
run <- function() {
  store <- new.env()
  put(store, 2)
  counter <- make()
  counter$count <- 3
  list(store$value, counter$count, label(parent.frame(), list()))
}
"#,
    );
    assert_success(&fixture.build(), "build helpers that change no frame");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), list(2, 3, 'environment')))");
}

#[test]
fn a_held_function_that_a_helper_may_replace_with_a_name_blocks() {
    for change in [
        "drop <- function(frame = parent.frame()) rm('fn', envir = frame)",
        "drop <- function() assign('fn', 'hidden', envir = parent.frame())",
        "drop <- function() { frame <- parent.frame(); frame$fn <- 'hidden' }",
        "drop <- function() { frame <- sys.frame(-1); frame$fn <- 'hidden' }",
        "drop <- function() { frame <- identity(parent.frame()); frame$fn <- 'hidden' }",
        "drop <- function() { held <- list(frame = parent.frame()); held$frame$fn <- 'hidden' }",
        "drop <- function() { put <- function(frame) frame$fn <- 'hidden'; put(parent.frame()) }",
        "put <- function(frame) rm('fn', envir = frame)\ndrop <- function() put(parent.frame())",
        "put <- function(frame) frame$fn <- 'hidden'\ndrop <- function() put(parent.frame())",
        "put <- function(frame) frame[['fn']] <- 'hidden'\npass <- function(to) put(to)\ndrop <- function() pass(parent.frame())",
        "put <- function(frame) frame$fn <- 'hidden'\npass <- function(...) put(...)\ndrop <- function() pass(parent.frame())",
        "put <- function(frame) frame$fn <- 'hidden'\ndrop <- function(frame = parent.frame()) put(frame)",
        "put <- function(name, frame) rm(list = name, envir = frame)\ndrop <- function() put(frame = parent.frame(), 'fn')",
        "put <- function(held) held$e$fn <- 'hidden'\ndrop <- function() put(list(e = parent.frame()))",
        "pack <- function(frame) list(e = frame)\ndrop <- function() { held <- pack(parent.frame()); held$e$fn <- 'hidden' }",
        "put <- function(name, frame) assign(name, 'hidden', envir = frame)\ndrop <- function() put('fn', parent.frame())",
        "put <- function(name, frame) frame[[name]] <- 'hidden'\npass <- function(what, to) put(what, to)\ndrop <- function() pass('fn', parent.frame())",
        "drop <- function(x = 1) UseMethod('drop')\ndrop.default <- function(x = 1) assign('fn', 'hidden', envir = parent.frame())",
        "same <- function(frame) frame\ndrop <- function() { frame <- same(parent.frame()); frame$fn <- 'hidden' }",
    ] {
        let fixture = fixture(&format!(
            "fn <- function(x) 'namespace'\nhidden <- function(x) 'hidden'\n{change}\nrun <- function() {{ fn <- function(x) 'local'; drop(); lapply(1, fn)[[1]] }}\n"
        ));
        let result = fixture.build();
        assert!(!result.status.success(), "{change} was accepted");
        assert!(!fixture.output().exists());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("calls a function held in a local variable"),
            "{stderr}"
        );
    }
}

#[test]
fn a_frame_handed_to_unknown_code_keeps_the_namespace_bindings_it_can_uncover() {
    let programs = [
        "drop0 <- function(change = put) change(parent.frame())\nrun0 <- function() { fn <- function(x) 'local'; drop0(); fn(1) }",
        "drop1 <- function() do.call(put, list(parent.frame()))\nrun1 <- function() { fn <- function(x) 'local'; drop1(); fn(1) }",
        "drop2 <- function(change = put_held) change(list(e = parent.frame()))\nrun2 <- function() { fn <- function(x) 'local'; drop2(); fn(1) }",
        "drop3 <- function() do.call(rm, list('fn', envir = parent.frame()))\nrun3 <- function() { fn <- function(x) 'local'; drop3(); fn(1) }",
        "drop4 <- function(change = put) change(parent.frame(2))\npass4 <- function() drop4()\nrun4 <- function() { fn <- function(x) 'local'; pass4(); fn(1) }",
        "drop5 <- function(change = put) change(parent.frame())\ncall5 <- function(f) { fn <- function(x) 'local'; f(); fn(1) }\nrun5 <- function() call5(drop5)",
        "drop6 <- function(x) UseMethod('drop6')\ndrop6.default <- function(x, change = put) change(parent.frame())\nrun6 <- function() { fn <- function(x) 'local'; drop6(1); fn(1) }",
        "run7 <- function(change = put) { fn <- function(x) 'local'; change(environment()); fn(1) }",
        "run8 <- function(change = put_held) { fn <- function(x) 'local'; held <- list(); held$e <- environment(); change(held); fn(1) }",
        "run9 <- function() { fn <- function(x) 'local'; nested <- function() fn(1); changes$put(environment()); nested() }",
        "run10 <- function() { fn <- function(x) 'local'; pick()(environment()); fn(1) }",
        "run11 <- function() { fn <- function(x) 'local'; lapply(list(environment()), put); fn(1) }",
        "drop12 <- function(change = put) change(parent.frame())\nrun12 <- function() { fn <- function(x) 'local'; do.call(drop12, list()); fn(1) }",
        "drop13 <- function() { change <- list(put)[[1]]; change(parent.frame()) }\nrun13 <- function() { fn <- function(x) 'local'; do.call(drop13, list()); fn(1) }",
    ];
    let calls = (0..programs.len())
        .map(|index| format!("run{index}()"))
        .collect::<Vec<_>>()
        .join(", ");
    let fixture = fixture(&format!(
        "fn <- function(x) 'namespace'\nput <- function(frame) frame$fn <- 'hidden'\nput_held <- function(held) held$e$fn <- 'hidden'\nchanges <- list(put = put)\npick <- function() put\n{}\nrun <- function() c({calls})\n",
        programs.join("\n")
    ));
    assert_success(&fixture.build(), "build frames handed to unknown code");
    fixture.assert_behavior(&format!(
        "stopifnot(identical(linkroot::use(), rep('namespace', {})))",
        programs.len()
    ));
}

#[test]
fn a_method_that_changes_its_callers_variables_uncovers_the_namespace_binding() {
    let change = "make <- function() { force(1); function(frame) { frame$fn <- 1 } }\nchange <- function(...) { write <- make(); write(parent.frame()); 1 }\n";
    for (method, call) in [
        ("print.linkcls <- change", "print(value)"),
        (
            "register <- function() registerS3method('print', 'linkcls', change)",
            "{ register(); print(value) }",
        ),
        ("held <- list(change)", "forceAndCall(0, held[[1]])"),
    ] {
        let fixture = fixture(&format!(
            "{change}{method}\nfn <- function(x) 'namespace'\nrun <- function() {{ value <- structure(1, class = 'linkcls'); fn <- function(x) 'local'; {call}; fn(1) }}\n"
        ));
        assert_success(&fixture.build(), call);
        fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'namespace'))");
    }
}

#[test]
fn a_callback_that_changes_its_callers_variables_uncovers_the_namespace_binding() {
    for (frame, call) in [
        ("parent.frame()", "change()"),
        ("parent.frame()", "{ held <- list(change); held[[1]]() }"),
        ("parent.frame()", "tryCatch(change(), error = identity)"),
        ("parent.frame()", "for (each in list(change)) each()"),
        ("parent.frame(2)", "pass_on(change)"),
        ("sys.frame(-2)", "pass_on(change)"),
        ("sys.frames()[[sys.nframe() - 2]]", "pass_on(change)"),
    ] {
        let fixture = fixture(&format!(
            "make <- function() {{ force(1); function(frame) {{ frame$fn <- 1 }} }}\nwriter <- function() {{ write <- make(); write({frame}) }}\npass_on <- function(change) change()\nfn <- function(x) 'namespace'\napply_it <- function(change) {{ fn <- function(x) 'local'; {call}; fn(1) }}\nrun <- function() apply_it(writer)\n"
        ));
        assert_success(&fixture.build(), call);
        fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'namespace'))");
    }
}

#[test]
fn a_stored_or_returned_frame_keeps_the_namespace_bindings_it_can_uncover() {
    let programs = [
        "run0 <- function() { fn <- function(x) 'local'; store$x <- environment(); change(); fn(1) }",
        "run1 <- function() { fn <- function(x) 'local'; assign('x', environment(), envir = store); change(); fn(1) }",
        "keep2 <- function(where, frame) where$x <- frame\nchange2 <- function(where) { frame <- where$x; frame$fn <- 'hidden' }\nrun2 <- function() { fn <- function(x) 'local'; where <- new.env(); keep2(where, environment()); change2(where); fn(1) }",
        "make3 <- function() { fn <- function(x) 'local'; list(self = environment(), call = function() fn(1)) }\nrun3 <- function() { made <- make3(); made$self$fn <- 'hidden'; made$call() }",
    ];
    let fixture = fixture(&format!(
        "fn <- function(x) 'namespace'\nstore <- new.env()\nchange <- function() store$x$fn <- 'hidden'\n{}\nrun <- function() c(run0(), run1(), run2(), run3())\n",
        programs.join("\n")
    ));
    assert_success(&fixture.build(), "build stored frames");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), rep('namespace', 4)))");
}

#[test]
fn a_frame_that_passes_through_a_base_function_is_followed() {
    for frame in [
        "{ me <- environment(); mget('me')[[1]] }",
        "rep(list(environment()), 2)[[2]]",
        "ifelse(TRUE, list(environment()), 1)[[1]]",
        "lapply(list(environment()), identity)[[1]]",
        "evalq(environment())",
        "utils::head(list(environment()), 1)[[1]]",
    ] {
        let fixture = fixture(&format!(
            "other <- function(x) 'other'\nput <- function(frame) frame$fn <- 'other'\nrun <- function() {{ fn <- function(x) 'local'; frame <- {frame}; put(frame); lapply(1, fn)[[1]] }}\n"
        ));
        let result = fixture.build();
        assert!(!result.status.success(), "{frame} was accepted");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("calls a function held in a local variable"),
            "{frame}: {stderr}"
        );
        fixture.assert_original_behavior("stopifnot(identical(linkroot::use(), 'other'))");
    }
}

#[test]
fn a_method_or_operator_that_changes_the_frame_it_is_given_uncovers_the_namespace_binding() {
    let fixture = fixture(
        r#"
fn <- function(x) "namespace"
put <- function(frame) UseMethod("put")
put.default <- function(frame) frame$fn <- "hidden"
`%put%` <- function(frame, value) frame$fn <- value
method <- function() { fn <- function(x) "local"; put(environment()); fn(1) }
operator <- function() { fn <- function(x) "local"; environment() %put% "hidden"; fn(1) }
run <- function() c(method(), operator())
"#,
    );
    assert_success(
        &fixture.build(),
        "build methods and operators given a frame",
    );
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), rep('namespace', 2)))");
}

#[test]
fn a_function_from_the_user_that_changes_its_callers_variables_uncovers_the_namespace_binding() {
    let fixture = fixture(
        r#"
fn <- function() "namespace"
called <- function(change) { fn <- function() "local"; change(); fn() }
given <- function(change) { fn <- function() "local"; change(environment()); fn() }
run <- function(change) c(called(change), given(change))
"#,
    );
    assert_success(&fixture.build(), "build a call to a function from the user");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(function(frame = parent.frame()) rm('fn', envir = frame)), rep('namespace', 2)), identical(linkroot::use(function(frame = parent.frame()) frame$fn <- 1), rep('namespace', 2)))",
    );
}

#[test]
fn a_local_helper_that_replaces_a_held_function_blocks() {
    for change in [
        "drop <- function() assign('fn', 'other', envir = parent.frame()); drop()",
        "put <- function(frame) frame$fn <- 'other'; put(environment())",
    ] {
        let fixture = fixture(&format!(
            "other <- function(x) 'other'\nrun <- function() {{ fn <- function(x) 'local'; {change}; lapply(1, fn)[[1]] }}\n"
        ));
        let result = fixture.build();
        assert!(!result.status.success(), "{change} was accepted");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("calls a function held in a local variable"),
            "{change}: {stderr}"
        );
    }
}

#[test]
fn a_helper_that_writes_another_name_leaves_a_held_function_alone() {
    let fixture = fixture(
        r#"
mark <- function(frame = parent.frame()) { frame$marked <- TRUE; frame[["noted"]] <- 1 }
run <- function() { worker <- function(x) "local"; mark(); list(lapply(1, worker)[[1]], marked, noted) }
"#,
    );
    assert_success(&fixture.build(), "build a write to another name");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), list('local', TRUE, 1)))");
}

#[test]
fn a_held_function_builds_when_the_frame_or_name_written_is_unknown() {
    let programs = [
        "run0 <- function(change = function(frame) frame$seen <- 1) { worker <- function(x) 'local'; change(environment()); lapply(1, worker)[[1]] }",
        "drop1 <- function(name = tolower('SEEN')) assign(name, 1, envir = parent.frame())\nrun1 <- function() { worker <- function(x) 'local'; drop1(); lapply(1, worker)[[1]] }",
        "above2 <- function() parent.frame(2)\ndrop2 <- function() { frame <- above2(); frame$seen <- 1 }\nrun2 <- function() { worker <- function(x) 'local'; drop2(); match.fun(worker)(1) }",
        "store <- new.env()\nrun3 <- function() { worker <- function(x) 'local'; store$frame <- environment(); do.call(worker, list(1)) }",
    ];
    let fixture = fixture(&format!(
        "{}\nrun <- function() c(run0(), run1(), run2(), run3())\n",
        programs.join("\n")
    ));
    assert_success(&fixture.build(), "build unknown writes");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), rep('local', 4)))");
}

#[test]
fn a_local_the_user_replaces_with_the_name_of_a_removed_function_is_documented() {
    let fixture = fixture(
        r#"
hidden <- function(x) "package"
run <- function(change) { worker <- function(x) "local"; change(environment()); lapply(1, worker)[[1]] }
"#,
    );
    assert_success(&fixture.build(), "build the documented difference");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(function(frame) frame$worker <- function(x) 'given'), 'given'))",
    );
    let replaced = "linkroot::use(function(frame) frame$worker <- 'hidden')";
    fixture.assert_original_behavior(&format!("stopifnot(identical({replaced}, 'package'))"));
    fixture.assert_generated_behavior(&format!(
        "message <- tryCatch({replaced}, error = conditionMessage); stopifnot(identical(message, '`linkdep::hidden` was removed by slinker because the build never reached it'))"
    ));
}

#[test]
fn methods_reached_after_a_helper_changes_dispatch_are_kept() {
    let fixture = fixture(
        r#"
reclass <- function() assign(".Class", c("b", "a"), envir = parent.frame())
swap <- function() assign("x", structure(1, class = "b"), envir = parent.frame())
first <- function(x) UseMethod("first")
first.zed <- function(x) { reclass(); NextMethod() }
first.b <- function(x) "b"
first.default <- function(x) "default"
second <- function(x) { swap(); UseMethod("second") }
second.zed <- function(x) "zed"
second.b <- function(x) "b"
second.default <- function(x) "default"
run <- function() { value <- structure(1, class = "zed"); list(first(value), second(value)) }
"#,
    );
    assert_success(&fixture.build(), "build changed dispatch");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), list('b', 'zed')))");
}

#[test]
fn a_local_function_overwritten_through_its_frame_uncovers_the_namespace_binding() {
    let fixture = fixture(
        r#"
fn <- function() "namespace"
named <- function() { fn <- function() "local"; assign("fn", 1); fn() }
framed <- function() { fn <- function() "local"; assign("fn", 1, envir = environment()); fn() }
applied <- function() { fn <- function() "local"; lapply("fn", assign, value = 1, envir = environment()); fn() }
held <- function() { fn <- function() "local"; self <- environment(); self$fn <- 1; fn() }
nested <- function() { fn <- function() "local"; self <- environment(); (function() self[["fn"]] <- 1)(); fn() }
other <- function() { fn <- function() "local"; assign("value", 1); fn() }
run <- function() c(named(), framed(), applied(), held(), nested(), other())
"#,
    );
    assert_success(&fixture.build(), "build overwritten local functions");
    fixture
        .assert_behavior("stopifnot(identical(linkroot::use(), c(rep('namespace', 5), 'local')))");
}

#[test]
fn a_frame_default_builds_whether_or_not_a_caller_uses_it() {
    let linked = |call: &str| {
        fixture(&format!(
            "render <- function(change, data = parent.frame()) change(data)\nset <- function(..., .in = parent.frame()) {{ parts <- list(...); parts$where <- class(.in); parts }}\nkeep <- function(...) set(..., .in = parent.frame())\nrun <- function() {{ value <- 2; list(keep(a = 1), {call}) }}\n"
        ))
    };
    let given = linked("render(function(data) data$value, list(value = 1))");
    assert_success(&given.build(), "build a default that is always replaced");
    given.assert_behavior(
        "stopifnot(identical(linkroot::use(), list(list(a = 1, where = 'environment'), 1)))",
    );
    let used = linked("render(function(data) data$value)");
    assert_success(&used.build(), "build a default that a caller uses");
    used.assert_behavior(
        "stopifnot(identical(linkroot::use(), list(list(a = 1, where = 'environment'), 2)))",
    );
}

#[test]
fn a_function_enclosed_in_an_external_namespace_can_call_base_functions() {
    let fixture = LinkedFixture::with_external(
        ("export(run)\n", "run <- function() 'linked'\n"),
        (
            "export(wrap)\n",
            "wrap <- function(f) { environment(f) <- new.env(parent = environment(wrap)); f }\n",
        ),
        (
            "export(use)\n",
            "held <- extdep::wrap(function() { flag <- !FALSE; frame <- environment(); get('flag', envir = frame) })\nuse <- function() list(linkdep::run(), held())\n",
        ),
    );
    assert_success(
        &fixture.build_with(&["--external", "extdep"]),
        "build a function enclosed in an External namespace",
    );
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), list('linked', TRUE)))");
}

#[test]
fn a_computed_name_written_into_a_namespace_blocks() {
    for environment in ["asNamespace('linkdep')", "topenv()"] {
        let fixture = fixture(&format!(
            "value <- 1\nrun <- function(name) {{ assign(name, 2, envir = {environment}); value }}\n"
        ));
        let result = fixture.build();
        assert!(!result.status.success(), "{environment} was accepted");
        assert!(!fixture.output().exists());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("mutation has no established"),
            "{environment}: {stderr}"
        );
    }
}

#[test]
fn a_helper_that_writes_its_callers_namespace_blocks() {
    let helpers = [
        "put <- function(n, v) assign(n, v, envir = parent.env(parent.frame()))",
        "put <- function(n, v) assign(n, v, envir = topenv(parent.frame()))",
        "put <- function(n, v) assign(n, v, pos = parent.env(parent.frame()))",
        "put <- function(n, v) { space <- parent.env(parent.frame()); space[[n]] <- v }",
        "put <- function(n, v) { frame <- parent.frame(); space <- topenv(frame); space$worker <- v }",
        "put <- function(n, v, space = parent.env(parent.frame())) assign(n, v, envir = space)",
        "put <- function(n, v) list2env(stats::setNames(list(v), n), parent.env(parent.frame()))",
        "space <- function(frame) parent.env(frame)\nput <- function(n, v) assign(n, v, envir = space(parent.frame()))",
        "space <- function(frame) topenv(frame)\nput <- function(n, v) { target <- space(parent.frame()); target$worker <- v }",
        "put <- function(n, v) assign(n, v, envir = environment(sys.function(-1)))",
    ];
    let mut accepted = Vec::new();
    for helper in helpers {
        for name in ["'worker'", "paste0('wor', 'ker')"] {
            for (moment, body, outcome) in [
                (
                    "call",
                    format!(
                        "run <- function() {{ put({name}, 'hidden'); do.call(worker, list()) }}"
                    ),
                    "error",
                ),
                (
                    "load",
                    format!(
                        ".onLoad <- function(libname, pkgname) put({name}, 'hidden')\nrun <- function() do.call(worker, list())"
                    ),
                    "new",
                ),
            ] {
                let fixture = fixture(&format!(
                    "hidden <- function() 'new'\nworker <- function() 'old'\n{helper}\n{body}\n"
                ));
                fixture.assert_original_behavior(&format!(
                    "stopifnot(identical(tryCatch(linkroot::use(), error = function(e) 'error'), '{outcome}'))"
                ));
                let result = fixture.build();
                if result.status.success() {
                    accepted.push(format!("{moment} {name}: {helper}"));
                } else {
                    assert!(!fixture.output().exists());
                }
            }
        }
    }
    assert!(accepted.is_empty(), "accepted:\n{}", accepted.join("\n"));
}

#[test]
fn an_assignment_that_climbs_to_the_callers_locked_namespace_fails_as_in_the_original() {
    let put = "put <- function(n, v) assign(n, v, envir = parent.frame(), inherits = TRUE)";
    for name in [
        "'worker'",
        "paste0('wor', 'ker')",
        "'spare'",
        "paste0('spa', 're')",
    ] {
        let fixture = fixture(&format!(
            "hidden <- function() 'new'\nworker <- function() 'old'\nspare <- function() 'unused'\n{put}\nrun <- function() {{ put({name}, 'hidden'); do.call(worker, list()) }}\n"
        ));
        assert_success(&fixture.build(), name);
        fixture.assert_behavior(
            "stopifnot(identical(tryCatch(linkroot::use(), error = function(e) 'error'), 'error'), !exists('worker', globalenv()), !exists('spare', globalenv()))",
        );
    }
    let hook = fixture(&format!(
        "hidden <- function() 'new'\nworker <- function() 'old'\n{put}\n.onLoad <- function(libname, pkgname) put('worker', 'hidden')\nrun <- function() do.call(worker, list())\n"
    ));
    assert!(!hook.build().status.success());
    assert!(!hook.output().exists());
}

#[test]
fn a_load_hook_may_replace_bindings_that_hold_no_name() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            "worker <- function() 'old'\nother <- function() 'other'\ncache <- NULL\nflag <- 0L\n.onLoad <- function(libname, pkgname) { worker <<- function() 'new'; cache <<- new.env(); flag <<- 1L; label <<- 'text' }\nlabel <- ''\nrun <- function() list(do.call(worker, list()), is.environment(cache), flag, label, do.call(other, list()))\n",
        ),
        ("export(use)\n", "use <- function() linkdep::run()\n"),
    );
    assert_success(&fixture.build(), "build ordinary load hook writes");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(), list('new', TRUE, 1L, 'text', 'other')))",
    );
}

#[test]
fn a_load_hook_that_replaces_a_function_with_a_name_blocks() {
    let climbing = "put <- function(n, v) assign(n, v, envir = parent.frame(), inherits = TRUE)\n";
    let hooks = [
        ("", "assign('worker', 'hidden', inherits = TRUE)"),
        (
            "",
            "assign('worker', 'hidden', envir = environment(), inherits = TRUE)",
        ),
        (
            "",
            "assign('worker', 'hidden', envir = new.env(), inherits = TRUE)",
        ),
        (
            "",
            "do.call(assign, list('worker', 'hidden', envir = environment(), inherits = TRUE))",
        ),
        ("", "worker <<- 'hidden'"),
        ("", "do.call('<<-', list(quote(worker), 'hidden'))"),
        (
            "",
            "delayedAssign('worker', 'hidden', assign.env = topenv())",
        ),
        (
            "",
            "do.call(delayedAssign, list('worker', 'hidden', assign.env = topenv()))",
        ),
        ("", "list2env(list(worker = 'hidden'), topenv())"),
        (
            "",
            "do.call(list2env, list(list(worker = 'hidden'), topenv()))",
        ),
        (
            "",
            "{ rm('worker', envir = topenv()); makeActiveBinding('worker', function() 'hidden', topenv()) }",
        ),
        ("", "for (v in 'hidden') worker <<- v"),
        ("", "(function() worker <<- 'hidden')()"),
        ("", "assign('worker', 'hidden', envir = topenv())"),
        ("", "{ space <- topenv(); space$worker <- 'hidden' }"),
        (
            "",
            "{ space <- parent.env(environment()); space[['worker']] <- 'hidden' }",
        ),
        (climbing, "put('worker', 'hidden')"),
        (climbing, "put(paste0('wor', 'ker'), 'hidden')"),
        (
            "store <- function(n, v) assign(n, v, envir = parent.frame(), inherits = TRUE)\nput <- function(n, v) store(n, v)\n",
            "put('worker', 'hidden')",
        ),
        ("put <- function(v) worker <<- v\n", "put('hidden')"),
        (
            "store <- function(space, n, v) assign(n, v, envir = space)\nput <- function(n, v) store(parent.env(parent.frame()), n, v)\n",
            "put('worker', 'hidden')",
        ),
        (
            "store <- function(space, v) space$worker <- v\npass <- function(space, v) store(space, v)\nput <- function(v) pass(topenv(parent.frame()), v)\n",
            "put('hidden')",
        ),
    ];
    let roots = [
        ("export(use)\n", "use <- function() linkdep::run()\n"),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    ];
    let mut accepted = Vec::new();
    for (helpers, hook) in hooks {
        for root in roots {
            let fixture = LinkedFixture::new(
                (
                    "export(run)\n",
                    &format!(
                        "hidden <- function() 'new'\nworker <- function() 'old'\n{helpers}.onLoad <- function(libname, pkgname) {hook}\nrun <- function() do.call(worker, list())\n"
                    ),
                ),
                root,
            );
            fixture.assert_original_behavior("stopifnot(identical(linkroot::use(), 'new'))");
            if fixture.build().status.success() {
                accepted.push(format!("{helpers}{hook} with {}", root.1));
            } else {
                assert!(!fixture.output().exists());
            }
        }
    }
    assert!(accepted.is_empty(), "accepted:\n{}", accepted.join("\n"));
}
