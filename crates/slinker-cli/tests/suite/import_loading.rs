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
