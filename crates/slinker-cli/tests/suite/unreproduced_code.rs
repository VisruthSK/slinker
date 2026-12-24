use crate::common::{LinkedFixture, assert_success};
use std::fs;

fn assert_blocks(fixture: &LinkedFixture, options: &[&str], expected: &[&str]) {
    let result = fixture.build_with(options);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "the build succeeded");
    assert!(!fixture.output().exists());
    for blocker in expected {
        assert!(stderr.contains(blocker), "missing `{blocker}`:\n{stderr}");
    }
}

#[test]
fn code_whose_effect_depends_on_what_was_removed_blocks() {
    let cases = [
        (
            "a",
            "file.exists(file.path(.libPaths(), 'linkdep'))",
            ".libPaths() lets Linked code",
        ),
        (
            "b",
            "sys.function(-1)(x)",
            "sys.function() with a frame argument",
        ),
        (
            "c",
            "do.call(identity, list(call(x, 1)))",
            "do.call() evaluates code",
        ),
        ("d", "do.call('local', list(x))", "local"),
        (
            "e",
            "stats::as.formula(x)",
            "as.formula() can turn text into code",
        ),
        (
            "f",
            "stats::reformulate(x)",
            "reformulate() can turn text into code",
        ),
        ("g", "formals(paste0(x, 'n'))", "formals() looks up a name"),
        (
            "h",
            "methods::existsFunction(x)",
            "existsFunction() looks up a name",
        ),
        (
            "i",
            "registerS3method('format', 'foozz', paste0(x, 'n'))",
            "registerS3method() looks up a name",
        ),
        ("j", "lapply(x, sys.function)", "sys.function"),
    ];
    let code = cases
        .iter()
        .map(|(name, body, _)| format!("{name} <- function(x) {body}\n"))
        .collect::<String>();
    let calls = cases
        .iter()
        .map(|(name, _, _)| format!("linkdep::{name}(x)"))
        .collect::<Vec<_>>()
        .join(", ");
    let exports = cases
        .iter()
        .map(|(name, _, _)| format!("export({name})\n"))
        .collect::<String>();
    let fixture = LinkedFixture::new(
        (&exports, &code),
        (
            "export(use)\n",
            &format!("use <- function(x) list({calls})\n"),
        ),
    );
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    for (name, body, message) in cases {
        assert!(
            stderr
                .lines()
                .any(|line| line.contains(&format!("linkdep::{name}:")) && line.contains(message)),
            "{body} was accepted:\n{stderr}"
        );
    }
}

#[test]
fn code_in_do_call_arguments_that_looks_up_names_blocks() {
    let arguments = [
        "list(quote(get('hidden')))",
        "list(quote(lapply(1, 'hidden')))",
        "list(quote(inner(eval(x))))",
        "list(call('get', 'hidden'))",
        "list(as.call(list(as.name('get'), 'hidden')))",
        "list(bquote(get(.(x))))",
        "list(substitute(x))",
        "c(list(quote(get('hidden'))), 1)",
        "list(quote(base::get('hidden')))",
        "list(quote(stats::as.formula('y ~ x')))",
        "list(quote(x('hidden')))",
        "list(quote(inner(x('hidden'))))",
        "list(quote(x$run('hidden')))",
        "list(bquote(x(.(1))))",
        "list(call('x', 'hidden'))",
        "list(as.call(list(quote(x), 'hidden')))",
        "list(quote(held('hidden')))",
        "list(quote(1 %x% 2))",
    ];
    let code = arguments
        .iter()
        .enumerate()
        .map(|(case, argument)| format!("export_{case} <- function(x) {{ held <- function(n) n; `%x%` <- x; do.call(same, {argument}) }}\n"))
        .collect::<String>();
    let calls = (0..arguments.len())
        .map(|case| format!("linkdep::export_{case}(x)"))
        .collect::<Vec<_>>()
        .join(", ");
    let exports = (0..arguments.len())
        .map(|case| format!("export(export_{case})\n"))
        .collect::<String>();
    let fixture = LinkedFixture::new(
        (
            &exports,
            &format!(
                "same <- function(x) x\ninner <- function(x) x\nhidden <- function(...) 1\n{code}"
            ),
        ),
        (
            "export(use)\n",
            &format!("use <- function(x) list({calls})\n"),
        ),
    );
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    for (case, argument) in arguments.iter().enumerate() {
        assert!(
            stderr
                .lines()
                .any(|line| line.contains(&format!("linkdep::export_{case}:"))
                    && line.contains("do.call() evaluates code")),
            "{argument} was accepted:\n{stderr}"
        );
    }
}

#[test]
fn functions_named_by_a_literal_string_are_kept() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            "hidden <- function(a, b = 2) a\nfmt <- function(x, ...) 'kept'\nrun <- function() { registerS3method('format', 'foozz', 'fmt'); list(names(formals('hidden')), names(formals(hidden)), do.call(paste, list('a', 'b')), format(structure(1, class = 'foozz'))) }\n",
        ),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    );
    assert_success(&fixture.build(), "build functions named by strings");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(), list(c('a', 'b'), c('a', 'b'), 'a b', 'kept')))",
    );
}

#[test]
fn an_external_package_that_depends_on_a_linked_one_blocks() {
    let mut fixture = LinkedFixture::with_external(
        ("export(value)\n", "value <- function() 1\n"),
        (
            "export(outer_value)\n",
            "outer_value <- function() linkdep::value()\n",
        ),
        (
            "export(use)\n",
            "use <- function() c(linkdep::value(), extdep::outer_value())\n",
        ),
    );
    fixture.make_external_depend_on_linked();
    assert_blocks(
        &fixture,
        &["--external", "extdep"],
        &["External `extdep` depends on Linked `linkdep`"],
    );
}

#[test]
fn a_data_script_that_calls_outside_base_r_blocks() {
    let fixture = LinkedFixture::new(
        ("export(value)\n", "value <- function() 1\n"),
        ("export(use)\n", "use <- function() linkdep::value()\n"),
    );
    let data = fixture.root().join("data");
    fs::create_dir(&data).expect("data directory");
    fs::write(
        data.join("plain.R"),
        "double <- function(x) x * 2\nplain <- data.frame(a = double(1:3), b = head(letters, 3))\n",
    )
    .expect("plain data script");
    assert_success(&fixture.build(), "build a plain data script");
    fixture.assert_behavior(
        "environment <- new.env(); data(plain, package = 'linkroot', envir = environment); stopifnot(identical(linkroot::use(), 1), identical(environment$plain$a, c(2, 4, 6)))",
    );
    fs::remove_dir_all(fixture.output()).expect("remove the first output");
    fs::write(data.join("linked.R"), "linked <- linkdep::value()\n").expect("data script");
    assert_blocks(&fixture, &[], &["Root data/linked.R uses `linkdep::value`"]);
}

#[test]
fn attached_package_functions_used_without_an_import_follow_the_same_rules() {
    for (code, reason) in [
        (
            "run <- function() as.character(packageVersion('linkdep'))\n",
            "packageVersion() is not imported",
        ),
        (
            "run <- function() packageDescription('linkdep')$Version\n",
            "packageDescription() is not imported",
        ),
        (
            "hidden <- function() 1\nrun <- function() getFromNamespace('hidden', 'linkdep')()\n",
            "getFromNamespace() is not imported",
        ),
        (
            "run <- function() 'linkdep' %in% rownames(installed.packages())\n",
            "raw installed.packages() observation",
        ),
        (
            "hidden <- function(x) x\nrun <- function() all.vars(as.formula(paste0('~ hid', 'den(y)')))\n",
            "as.formula() can turn text into code",
        ),
        (
            "hidden <- function() 1\nrun <- function(name = paste0('hid', 'den')) getFunction(name)()\n",
            "getFunction() looks up a name",
        ),
    ] {
        let fixture = LinkedFixture::new(
            ("export(run)\n", code),
            (
                "importFrom(linkdep, run)\nexport(use)\n",
                "use <- function() run()\n",
            ),
        );
        let result = fixture.build();
        assert!(!result.status.success(), "{code} was accepted");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains(reason), "{stderr}");
    }
}

#[test]
fn an_unimported_query_of_an_external_package_builds() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            "run <- function() identical(packageVersion('stats'), utils::packageVersion('stats'))\n",
        ),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    );
    assert_success(&fixture.build(), "build an unimported platform query");
    fixture.assert_behavior("stopifnot(linkroot::use())");
}
