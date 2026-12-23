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
