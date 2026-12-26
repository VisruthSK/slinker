use crate::common::{LinkedFixture, assert_success};

fn fixture(linked: &str) -> LinkedFixture {
    LinkedFixture::new(
        ("export(run)\n", linked),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function(...) run(...)\n",
        ),
    )
}

fn assert_blocks(linked: &str, reason: &str) {
    let fixture = fixture(linked);
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "{linked} was accepted");
    assert!(!fixture.output().exists());
    assert!(stderr.contains(reason), "{stderr}");
}

const HELPERS: &str = "secret <- function() 42\nhelper <- function() 1\n";

#[test]
fn a_local_variable_named_like_a_base_function_is_not_that_function() {
    let fixture = fixture(&format!(
        "{HELPERS}run <- function() {{ sum <- helper; environment(sum)$secret() }}\n"
    ));
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 42))");
}

#[test]
fn a_qualified_function_leads_to_its_namespace() {
    let fixture = fixture(&format!(
        "{HELPERS}run <- function() environment(linkdep:::helper)$secret()\n"
    ));
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 42))");
}

#[test]
fn a_function_from_a_call_may_lead_to_a_namespace() {
    assert_blocks(
        &format!(
            "{HELPERS}pick <- function() helper\nrun <- function() environment(pick())$secret()\n"
        ),
        "namespace-value target is not established",
    );
    assert_blocks(
        &format!(
            "{HELPERS}pick <- function(own) {{ if (own) return(function() 1); helper }}\nrun <- function() {{ f <- pick(FALSE); environment(f)$secret() }}\n"
        ),
        "namespace-value target is not established",
    );
    assert_blocks(
        &format!(
            "{HELPERS}pick <- function(own) {{ if (!own) return(helper); function() 1 }}\nrun <- function() {{ f <- pick(FALSE); environment(f)$secret() }}\n"
        ),
        "namespace-value target is not established",
    );
}

#[test]
fn the_environment_of_an_unknown_function_must_not_escape() {
    assert_blocks(
        &format!(
            "{HELPERS}peek <- function(e) e$secret()\nouter <- function() inner()\ninner <- function() peek(environment(sys.function(sys.parent())))\nrun <- function() outer()\n"
        ),
        "namespace value escapes without an established consumer",
    );
}

#[test]
fn a_linked_namespace_is_only_compared_with_a_known_one() {
    let fixture = fixture(&format!(
        "{HELPERS}run <- function() {{ ns <- topenv(); fetched <- getExportedValue('linkdep', 'run'); c(identical(environment(fetched), ns), identical(environment(run), asNamespace('linkdep')), identical(environment(list(sum = stats::sd)$sum), asNamespace('stats'))) }}\n"
    ));
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), c(TRUE, TRUE, TRUE)))");
    assert_blocks(
        &format!("{HELPERS}run <- function(f) identical(environment(f), asNamespace('linkdep'))\n"),
        "namespace value escapes without an established consumer",
    );
}

#[test]
fn a_replaced_function_is_not_the_one_first_assigned() {
    assert_blocks(
        &format!(
            "{HELPERS}`swap<-` <- function(x, value) value\nmake <- function() {{ inner <- function() 1; inner }}\nrun <- function() {{ f <- make(); swap(f) <- helper; environment(f)$secret() }}\n"
        ),
        "namespace-value target is not established",
    );
}

const TEMPLATE: &str = r#"
render <- function(text, mark) paste0(text, mark)
decorate <- function(x) paste0('<', x, '>')
compile <- function(x, mark = '!') {
    text <- x[1L]
    unused <- decorate(x)
    show <- decorate
    template <- function() render(text = show(text), mark = mark)
    class(template) <- 'template'
    template
}
"#;

#[test]
fn a_variable_of_the_call_that_made_a_function_can_be_changed() {
    let fixture = fixture(
        r#"
render <- function(text, mark) paste0(text, mark)
compile <- function(x, mark = '!') {
    text <- x[1L]
    template <- function() render(text = text, mark = mark)
    class(template) <- 'template'
    template
}
run <- function(x) {
    template <- compile(x)
    env <- environment(template)
    env$text <- toupper(env$text)
    template()
}
"#,
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use('a'), 'A!'))");
}

#[test]
fn a_changed_variable_must_not_decide_what_runs() {
    for name in ["show", "mark", "render"] {
        assert_blocks(
            &format!(
                "{TEMPLATE}run <- function(x) {{ template <- compile(x); env <- environment(template); env${name} <- x; template() }}\n"
            ),
            "whose value slinker relies on",
        );
    }
}

#[test]
fn a_function_reads_its_own_namespace_through_its_enclosure() {
    for namespace in [
        "topenv()",
        "topenv(environment())",
        "parent.env(environment())",
    ] {
        let fixture = fixture(&format!(
            "{HELPERS}other <- function() 1\nrun <- function() {{ ns <- {namespace}; ns$secret() + {namespace}[['other']]() }}\n"
        ));
        assert_success(&fixture.build(), namespace);
        fixture.assert_behavior("stopifnot(identical(linkroot::use(), 43))");
    }
}

#[test]
fn a_nested_function_reads_its_namespace_through_both_enclosures() {
    let fixture = fixture(&format!(
        "{HELPERS}run <- function() (function() parent.env(parent.env(environment()))$secret())()\n"
    ));
    assert_success(&fixture.build(), "build nested enclosures");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 42))");
}

#[test]
fn a_function_that_returns_a_namespace_blocks_as_a_value() {
    for body in [
        "{ enclosing <- topenv; enclosing()$secret() }",
        "do.call('topenv', list())$secret()",
        "{ enclosing <- parent.env; enclosing(environment())$secret() }",
    ] {
        assert_blocks(
            &format!("{HELPERS}run <- function() {body}\n"),
            "is used as a value",
        );
    }
}

#[test]
fn an_enclosing_namespace_only_has_proven_uses() {
    for body in [
        "length(as.list(topenv(), all.names = TRUE))",
        "{ ns <- parent.env(environment()); length(as.list(ns)) }",
        "{ ns <- topenv(); name <- paste0('sec', 'ret'); ns[[name]]() }",
        "{ ns <- parent.env(parent.frame()); ns$secret() }",
        "environment(sys.function())$secret()",
        "parent.env(topenv())$secret()",
    ] {
        assert_blocks(&format!("{HELPERS}run <- function() {body}\n"), "namespace");
    }
}

const COUNTER: &str = r#"
hidden <- function() 'hidden'
make <- function() {
    size <- 4L
    count <- NULL
    held <- NULL
    reset <- function() {
        count <<- 0L
        held <<- vector('list', size)
    }
    reset()
    add <- function(value) {
        count <<- count + 1L
        held[[count]] <<- value
    }
    get <- function() c(count, unlist(held))
    clone <- function() {
        copy <- make()
        frame <- environment(copy$get)
        frame$count <- count
        frame$held <- held
        copy
    }
    list(add = add, get = get, clone = clone)
}
"#;

#[test]
fn an_object_can_copy_its_private_data_into_another() {
    let fixture = fixture(&format!(
        "{COUNTER}run <- function() {{ first <- make(); first$add(5); second <- first$clone(); second$add(6); list(first$get(), second$get()) }}\n"
    ));
    assert_success(&fixture.build(), "build an object that copies itself");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), list(c(1, 5), c(2, 5, 6))))");
}

#[test]
fn private_data_that_can_decide_what_runs_must_not_change() {
    for (variable, body) in [
        ("held <- NULL", "{ hidden <- held; hidden() }"),
        ("held <- FALSE", "if (held) hidden()"),
        ("held <- 'hidden'", "held"),
        ("start <- 1; held <- start", "{ hidden <- start; hidden() }"),
    ] {
        let name = if variable.starts_with("start") {
            "start"
        } else {
            "held"
        };
        assert_blocks(
            &format!(
                "hidden <- function() 'hidden'\nmake <- function() {{ {variable}; list(get = function() {body}) }}\nrun <- function() {{ made <- make(); frame <- environment(made$get); frame${name} <- function() 'written'; made$get() }}\n"
            ),
            "whose value slinker relies on",
        );
    }
}

#[test]
fn a_replaced_member_is_not_the_one_the_function_returned() {
    assert_blocks(
        "make <- function() { count <- 1; list(get = function() count) }\nother <- function() { count <- 9; function() count }\nrun <- function() { made <- make(); made$get <- other(); frame <- environment(made$get); frame$count <- 5; made$get() }\n",
        "namespace-value target is not established",
    );
}

#[test]
fn a_write_to_a_name_no_package_defines_reaches_the_global_environment() {
    let fixture = fixture(
        "run <- function() { slinker_total <<- 7; slinker_items <<- list(); slinker_items$a <<- 3; tryCatch(letters <<- 'x', error = function(e) 'locked') }\n",
    );
    assert_success(&fixture.build(), "build writes to new global names");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(), 'locked'), identical(get('slinker_total', globalenv()), 7), identical(get('slinker_items', globalenv()), list(a = 3)))",
    );
}
