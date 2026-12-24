use crate::common::{LinkedFixture, assert_success};

const EXTERNAL: (&str, &str) = (
    "export(unused)\nS3method(format, linkitem)\n",
    "unused <- function() NULL\nformat.linkitem <- function(x, ...) 'external method'\n.onLoad <- function(libname, pkgname) options(import.loading = c(getOption('import.loading'), pkgname))\n",
);
const LINKED: &str = "state <- new.env()\nitem <- function() structure(1, class = 'linkitem')\nseen <- function() state$seen\n.onLoad <- function(libname, pkgname) state$seen <- getOption('import.loading', 'nothing')\n";
const ROOT: &str = "use <- function() list(format(item()), seen(), getOption('import.loading'))\n";

fn assert_loads_as_in_the_original(linked: &str, root: &str, seen: &str) {
    let fixture = LinkedFixture::with_external((linked, LINKED), EXTERNAL, (root, ROOT));
    assert_success(
        &fixture.build_with(&["--external", "extdep"]),
        "build with an unreached External import",
    );
    fixture.assert_behavior(&format!(
        "stopifnot(identical(linkroot::use(), list('external method', '{seen}', 'extdep')))"
    ));
}

#[test]
fn an_unreached_external_import_of_the_root_loads() {
    assert_loads_as_in_the_original(
        "export(item, seen)\n",
        "importFrom(linkdep, item, seen)\nimport(extdep)\nexport(use)\n",
        "nothing",
    );
}

#[test]
fn an_unreached_external_import_loads_before_a_later_linked_import() {
    assert_loads_as_in_the_original(
        "export(item, seen)\n",
        "import(extdep)\nimportFrom(linkdep, item, seen)\nexport(use)\n",
        "extdep",
    );
}

#[test]
fn an_unreached_external_import_of_a_linked_package_loads_before_its_hook() {
    assert_loads_as_in_the_original(
        "import(extdep)\nexport(item, seen)\n",
        "importFrom(linkdep, item, seen)\nexport(use)\n",
        "extdep",
    );
}

#[test]
fn an_unreached_external_import_of_a_package_reached_only_by_name_blocks() {
    let fixture = LinkedFixture::with_external(
        ("import(extdep)\nexport(item, seen)\n", LINKED),
        EXTERNAL,
        (
            "export(use)\n",
            "use <- function() list(format(linkdep::item()), getOption('import.loading'))\n",
        ),
    );
    let result = fixture.build_with(&["--external", "extdep"]);
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("imports External `extdep`, which nothing reaches"),
        "{stderr}"
    );
}

#[test]
fn a_reached_external_import_loads_in_the_original_order() {
    for (imports, seen, method) in [
        (
            "importFrom(linkdep, item, seen)\nimportFrom(extdep, unused)\n",
            "nothing",
            "external method",
        ),
        (
            "importFrom(extdep, unused)\nimportFrom(linkdep, item, seen)\n",
            "extdep",
            "linked method",
        ),
    ] {
        let fixture = LinkedFixture::with_external(
            (
                "export(item, seen)\nS3method(format, linkitem)\n",
                &format!("{LINKED}format.linkitem <- function(x, ...) 'linked method'\n"),
            ),
            EXTERNAL,
            (
                &format!("{imports}export(use)\n"),
                "use <- function() list(unused(), seen(), format(item()))\n",
            ),
        );
        assert_success(
            &fixture.build_with(&["--external", "extdep"]),
            "build with a reached External import",
        );
        fixture.assert_behavior(&format!(
            "stopifnot(identical(linkroot::use(), list(NULL, '{seen}', '{method}')))"
        ));
    }
}

#[test]
fn a_linked_hook_runs_before_the_root_registers_methods() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            "state <- new.env()\n.onLoad <- function(libname, pkgname) state$n <- length(sapply(structure(list(1), class = 'noisy'), identity))\nrun <- function() state$n\n",
        ),
        (
            "importFrom(linkdep, run)\nS3method(as.list, noisy)\nexport(use)\n",
            "as.list.noisy <- function(x, ...) list(1, 2, 3)\nuse <- function() run()\n",
        ),
    );
    assert_success(
        &fixture.build(),
        "build with a Root method a hook could reach",
    );
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 1L))");
}

#[test]
fn a_root_method_replaces_the_one_a_linked_package_registers() {
    let root = (
        "importFrom(linkdep, item)\nS3method(format, linkitem)\nexport(use)\n",
        "use <- function() item()\nformat.linkitem <- function(x, ...) 'root'\n",
    );
    let item = "item <- function() structure(1, class = 'linkitem')\n";
    for (namespace, method) in [
        (
            "export(item)\nS3method(format, linkitem)\n",
            "format.linkitem <- function(x, ...) 'linked'\n",
        ),
        (
            "export(item)\n",
            ".onLoad <- function(libname, pkgname) registerS3method('format', 'linkitem', function(x, ...) 'linked')\n",
        ),
    ] {
        let fixture = LinkedFixture::new((namespace, &format!("{item}{method}")), root);
        assert_success(&fixture.build(), "build with competing S3 registrations");
        fixture.assert_behavior("stopifnot(identical(format(linkroot::use()), 'root'))");
    }
}

#[test]
fn a_root_method_replaces_the_one_an_unreached_external_import_registers() {
    let fixture = LinkedFixture::with_external(
        (
            "export(item)\n",
            "item <- function() structure(1, class = 'linkitem')\n",
        ),
        EXTERNAL,
        (
            "importFrom(linkdep, item)\nimport(extdep)\nS3method(format, linkitem)\nexport(use)\n",
            "use <- function() item()\nformat.linkitem <- function(x, ...) 'root'\n",
        ),
    );
    assert_success(
        &fixture.build_with(&["--external", "extdep"]),
        "build with competing S3 registrations",
    );
    fixture.assert_behavior("stopifnot(identical(format(linkroot::use()), 'root'))");
}

#[test]
fn root_namespace_metadata_lists_imports_and_methods_as_installed() {
    let fixture = LinkedFixture::new(
        (
            "export(gen, unused)\nS3method(gen, default)\n",
            "gen <- function(x) UseMethod('gen')\ngen.default <- function(x) 'default'\nunused <- function() NULL\n",
        ),
        (
            "import(linkdep)\nimportFrom(stats, median)\nexport(imports, methods)\nS3method(print, first)\nS3method(gen, second)\nS3method(tinylate::render, third)\nS3method(format, fourth)\nS3method(linkdep::gen, fifth)\n",
            "print.first <- function(x, ...) invisible(x)\ngen.second <- function(x) 'second'\nrender.third <- function(x) 'third'\nformat.fourth <- function(x, ...) 'fourth'\ngen.fifth <- function(x) 'fifth'\nimports <- function() getNamespaceImports('linkroot')\nmethods <- function() getNamespaceInfo('linkroot', 'S3methods')\n",
        ),
    );
    fixture.declare_root_dependencies("Imports: linkdep, stats\nSuggests: tinylate");
    assert_success(&fixture.build(), "build a Root that reads its own metadata");
    fixture.assert_behavior(
        "imports <- linkroot::imports(); stopifnot(identical(names(imports), c('base', 'linkdep', 'stats')), setequal(imports$linkdep, c('gen', 'unused')), identical(unname(imports$stats), 'median')); methods <- linkroot::methods(); stopifnot(identical(methods[, 2L], c('first', 'second', 'third', 'fourth', 'fifth')), identical(methods[, 4L], c(NA, NA, 'tinylate', NA, 'linkdep')))",
    );
}

#[test]
fn an_import_named_like_a_base_function_replaces_it_in_root_code() {
    let fixture = LinkedFixture::with_external(
        (
            "export(all, make)\n",
            "all <- function(...) 'linked all'\nmake <- function() { result <- 'made any'; function(...) result }\n",
        ),
        (
            "export(length)\n",
            "length <- function(x) 'external length'\n",
        ),
        (
            "importFrom(linkdep, all, make)\nimportFrom(extdep, length)\nexport(use)\n",
            "any <- make()\nuse <- function() list(all(TRUE), length(1:3), any(FALSE))\n",
        ),
    );
    assert_success(
        &fixture.build_with(&["--external", "extdep"]),
        "build imports named like base functions",
    );
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::use(), list('linked all', 'external length', 'made any')))",
    );
}

#[test]
fn the_root_hook_sees_the_call_that_r_makes() {
    let fixture = LinkedFixture::new(
        ("export(run)\n", "run <- function() 1\n"),
        (
            "importFrom(linkdep, run)\nexport(use)\n",
            "state <- new.env()\n.onLoad <- function(libname, pkgname) state$call <- deparse(sys.call())\nuse <- function() { run(); state$call }\n",
        ),
    );
    assert_success(&fixture.build(), "build a Root hook that reads its call");
    fixture.assert_behavior("stopifnot(identical(linkroot::use(), 'fun(libname, pkgname)'))");
}
