use crate::common::{LinkedFixture, assert_success, slinker, user_library_arguments};
use std::ffi::{OsStr, OsString};
use std::fs;

const PERSON: &str = "setClass('Person', representation(name = 'character'))\n";
const GENERIC: &str = "setGeneric('describe', function(x) standardGeneric('describe'))\n";
const SHAPES: (&str, &str) = (
    "import(methods)\nexport(shape, area)\nexportClasses(Shape)\nexportMethods(area)\n",
    "setClass('Shape', representation(width = 'numeric'))\nshape <- function(width) new('Shape', width = width)\nsetGeneric('area', function(s) standardGeneric('area'))\nsetMethod('area', 'Shape', function(s) s@width^2)\n",
);

fn calling_run(namespace: &str, code: &str) -> LinkedFixture {
    LinkedFixture::new(
        (&format!("import(methods)\nexport(run)\n{namespace}"), code),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "use <- function() run()\n",
        ),
    )
}

fn assert_blocks(fixture: &LinkedFixture, expected: &str) {
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success(), "accepted: {expected}");
    assert!(!fixture.output().exists());
    assert!(stderr.contains(expected), "{expected}: {stderr}");
}

fn assert_accepts(fixture: &LinkedFixture, behavior: &str) {
    assert_success(&fixture.build(), behavior);
    fixture.assert_behavior(behavior);
}

#[test]
fn a_linked_function_that_makes_an_object_of_its_own_class_blocks() {
    for call in [
        "new('Person', name = 'a')",
        "methods::new('Person', name = 'a')",
        "do.call('new', list('Person', name = 'a'))",
        "lapply('Person', new, name = 'a')[[1L]]",
        "utils::getFromNamespace('new', 'methods')('Person', name = 'a')",
        "getExportedValue('methods', 'new')('Person', name = 'a')",
        "asNamespace('methods')$new('Person', name = 'a')",
        "get('new', envir = asNamespace('methods'))('Person', name = 'a')",
    ] {
        assert_blocks(
            &calling_run("", &format!("{PERSON}run <- function() {call}@name\n")),
            "uses S4 classes or methods, and those of package `linkdep` are not reproduced",
        );
    }
}

#[test]
fn a_linked_function_that_finds_methods_without_importing_it_blocks() {
    assert_blocks(
        &LinkedFixture::new(
            (
                "export(run)\n",
                "methods::setClass('Person', methods::representation(name = 'character'))\nrun <- function() new('Person', name = 'a')@name\n",
            ),
            (
                "importFrom(linkdep, run)\nexport(use)\n",
                "use <- function() run()\n",
            ),
        ),
        "`new` uses S4 classes or methods",
    );
}

#[test]
fn a_reexported_linked_constructor_blocks() {
    assert_blocks(
        &LinkedFixture::new(
            (
                "import(methods)\nexport(person)\nexportClasses(Person)\n",
                &format!("{PERSON}person <- function(n) new('Person', name = n)\n"),
            ),
            ("importFrom(linkdep, person)\nexport(person)\n", ""),
        ),
        "`new` uses S4 classes or methods",
    );
}

#[test]
fn a_linked_generic_blocks_when_it_is_called() {
    assert_blocks(
        &calling_run(
            "exportMethods(describe)\n",
            &format!(
                "helper <- function(x) paste0('<', x, '>')\n{GENERIC}setMethod('describe', 'character', function(x) helper(x))\nrun <- function() describe('a')\n"
            ),
        ),
        "holds an S4 object",
    );
}

#[test]
fn a_stored_linked_instance_blocks() {
    assert_blocks(
        &calling_run(
            "",
            "setClass('Tag', contains = 'character')\nheld <- list(new('Tag', 'a'))\nrun <- function() length(held)\n",
        ),
        "holds an S4 object",
    );
}

#[test]
fn a_root_that_uses_a_linked_class_blocks() {
    assert_blocks(
        &LinkedFixture::new(
            (
                "import(methods)\nexport(run)\n",
                &format!("{PERSON}run <- function() 'a'\n"),
            ),
            (
                "importFrom(linkdep, run)\nimportFrom(methods, new)\nexport(use)\n",
                "use <- function() new('Person', name = run())@name\n",
            ),
        ),
        "`new` uses S4 classes or methods",
    );
}

#[test]
fn a_linked_function_that_defines_a_class_blocks() {
    assert_blocks(
        &calling_run(
            "",
            "run <- function() { setClass('Late', representation(n = 'numeric'), where = globalenv()); 1 }\n",
        ),
        "`setClass` changes S4 classes or methods from a Linked package",
    );
}

#[test]
fn a_linked_method_on_a_generic_of_another_package_blocks() {
    assert_blocks(
        &LinkedFixture::new(
            (
                "import(methods)\nexport(tag)\nexportMethods(show)\n",
                "setOldClass('tag')\nsetMethod('show', 'tag', function(object) cat('TAG\\n'))\ntag <- function() structure(1, class = 'tag')\n",
            ),
            (
                "importFrom(linkdep, tag)\nexport(use)\n",
                "use <- function() tag()\n",
            ),
        ),
        "registers S4 methods for `show` of package `methods` when it loads",
    );
}

#[test]
fn unreached_linked_s4_still_builds() {
    assert_accepts(
        &calling_run(
            "exportClasses(Person)\nexportMethods(describe)\n",
            &format!(
                "{PERSON}{GENERIC}setMethod('describe', 'Person', function(x) x@name)\nhelper <- function(x) paste0('<', x, '>')\nrun <- function() helper('a')\n"
            ),
        ),
        "stopifnot(identical(linkroot::use(), '<a>'))",
    );
}

#[test]
fn class_questions_without_linked_s4_still_build() {
    assert_accepts(
        &calling_run(
            "",
            "run <- function() c(is(1, 'numeric'), is('a', 'numeric'), identical(as(1.5, 'integer'), 1L))\n",
        ),
        "stopifnot(identical(linkroot::use(), c(TRUE, FALSE, TRUE)))",
    );
}

#[test]
fn a_linked_function_using_external_s4_still_builds() {
    let fixture = LinkedFixture::with_external(
        (
            "importFrom(methods, slot, validObject)\nexport(run)\n",
            "run <- function(s) { s@width <- 4; validObject(s); c(extdep::area(s), slot(s, 'width'), extdep::area(extdep::shape(3))) }\n",
        ),
        SHAPES,
        (
            "importFrom(linkdep, run)\nimportFrom(extdep, shape)\nexport(use)\n",
            "use <- function() run(shape(2))\n",
        ),
    );
    fixture.declare_linked_imports("extdep, methods");
    assert_success(&fixture.build_with(&["--external", "extdep"]), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), c(16, 4, 9)))");
}

#[test]
fn a_linked_class_checked_by_a_slot_assignment_blocks() {
    for write in ["s@width <- tag", "slot(s, 'width') <- tag"] {
        let fixture = LinkedFixture::with_external(
            (
                "import(methods)\nexport(run)\n",
                &format!(
                    "setOldClass(c('tag', 'numeric'))\nrun <- function(s) {{ tag <- structure(5, class = 'tag'); {write}; extdep::area(s) }}\n"
                ),
            ),
            SHAPES,
            (
                "importFrom(linkdep, run)\nimportFrom(extdep, shape)\nexport(use)\n",
                "use <- function() run(shape(2))\n",
            ),
        );
        fixture.declare_linked_imports("extdep, methods");
        let result = fixture.build_with(&["--external", "extdep"]);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success(), "accepted: {write}");
        assert!(
            stderr.contains("`slot<-` uses S4 classes or methods"),
            "{write}: {stderr}"
        );
    }
}

#[test]
fn a_root_that_exports_a_method_blocks() {
    assert_blocks(
        &LinkedFixture::new(
            ("export(run)\n", "run <- function(x) x\n"),
            (
                "importFrom(linkdep, run)\nimport(methods)\nexportMethods(describe)\n",
                &format!("{GENERIC}setMethod('describe', 'character', function(x) run(x))\n"),
            ),
        ),
        "exports S4 classes or methods",
    );
}

#[test]
fn a_root_with_an_internal_generic_still_builds() {
    assert_accepts(
        &LinkedFixture::new(
            ("export(run)\n", "run <- function(x) paste0('<', x, '>')\n"),
            (
                "importFrom(linkdep, run)\nimport(methods)\nexport(use)\n",
                &format!(
                    "{GENERIC}setMethod('describe', 'character', function(x) run(x))\nuse <- function() describe('a')\n"
                ),
            ),
        ),
        "stopifnot(identical(linkroot::use(), '<a>'))",
    );
}

#[test]
fn jsonlite_reads_json_and_blocks_writing_it() {
    for (function, builds) in [("fromJSON", true), ("toJSON", false)] {
        let directory = tempfile::tempdir().expect("fixture tempdir");
        let root = directory.path().join("jsonroot");
        fs::create_dir_all(root.join("R")).expect("R directory");
        fs::write(
            root.join("DESCRIPTION"),
            "Package: jsonroot\nVersion: 1.0.0\nTitle: Fixture\nDescription: Fixture.\nLicense: MIT\nImports: jsonlite\n",
        )
        .expect("DESCRIPTION");
        fs::write(
            root.join("NAMESPACE"),
            format!("importFrom(jsonlite, {function})\nexport(use)\n"),
        )
        .expect("NAMESPACE");
        fs::write(
            root.join("R/code.R"),
            format!("use <- function(x) {function}(x)\n"),
        )
        .expect("R code");
        let mut arguments = vec![OsString::from("analyze"), OsString::from("--json")];
        arguments.extend(user_library_arguments());
        arguments.push(root.into_os_string());
        let arguments = arguments
            .iter()
            .map(OsString::as_os_str)
            .collect::<Vec<&OsStr>>();
        let report: serde_json::Value =
            serde_json::from_slice(&slinker(&arguments).stdout).expect("report");
        let s4 = report["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .any(|diagnostic| diagnostic.to_string().contains("S4"));
        assert_eq!(s4, !builds, "{function}: {}", report["diagnostics"]);
    }
}
