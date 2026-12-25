use crate::common::{LinkedFixture, assert_success, discover_r_home, r_executable};
use std::fs;
use std::process::Command;

const EVERY_USE_GIVES_THE_PACKAGE_S_OWN_VALUE: &str = r#"
namespace <- loadNamespace('linkroot')
tested <- namespace$tested()
stopifnot(length(tested) > 200)
wrong <- character()
for (index in seq_along(tested)) {
  use <- namespace[[paste0('use', index)]]
  for (repetition in 1:4) {
    values <- tryCatch(use(), error = function(error) pairlist(error = conditionMessage(error)))
    own <- vapply(as.list(values), function(value) {
      if (is.function(value)) value <- value(1)
      identical(unname(value), 'own')
    }, NA)
    if (length(own) != 6L || !all(own)) {
      wrong <- c(wrong, sprintf('%s (%s)', tested[[index]], toString(names(own)[!own])))
      break
    }
  }
}
if (length(wrong)) stop(length(wrong), ' wrong: ', paste(wrong, collapse = '; '))
"#;

const EVERY_USE_IS_COMPILED: &str = r#"
compiler::enableJIT(0)
namespace <- loadNamespace('linkroot')
tested <- namespace$tested()
compiled <- vapply(seq_along(tested), function(index) {
  any(grepl('<bytecode', capture.output(print(namespace[[paste0('use', index)]]))))
}, NA)
stopifnot(identical(tested[!compiled], 'browser'))
"#;

fn special_names(origin: &str, representation: &str) -> LinkedFixture {
    let folder = tempfile::tempdir().expect("generated code");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/suite/compiler_names.R");
    let output = Command::new(r_executable(&discover_r_home()))
        .args(["--vanilla", "--slave", "-f", script, "--args"])
        .arg(folder.path())
        .args([origin, representation])
        .output()
        .expect("list the names R's compiler treats specially");
    assert_success(&output, "list the names R's compiler treats specially");
    let read = |name: &str| fs::read_to_string(folder.path().join(name)).expect(name);
    LinkedFixture::new(
        (&read("linked-namespace"), &read("linked-code")),
        (&read("root-namespace"), &read("root-code")),
    )
}

fn assert_own_values(fixture: LinkedFixture) {
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(EVERY_USE_GIVES_THE_PACKAGE_S_OWN_VALUE);
    fixture.assert_behavior(&format!(
        "compiler::enableJIT(0)\n{EVERY_USE_GIVES_THE_PACKAGE_S_OWN_VALUE}"
    ));
    fixture.assert_behavior(EVERY_USE_IS_COMPILED);
}

#[test]
fn imported_functions_replace_the_compiler_s_own() {
    assert_own_values(special_names("imported", "source"));
}

#[test]
fn imported_objects_replace_the_compiler_s_own() {
    assert_own_values(special_names("imported", "stored"));
}

#[test]
fn root_functions_replace_the_compiler_s_own() {
    assert_own_values(special_names("own", "source"));
}

#[test]
fn root_objects_replace_the_compiler_s_own() {
    assert_own_values(special_names("own", "stored"));
}

#[test]
fn functions_installed_without_bytecode_use_the_package_s_own_values() {
    let mut fixture = special_names("imported", "stored");
    assert_success(&fixture.build(), "build");
    fixture.install_with("R_COMPILE_PKGS", "0");
    fixture.assert_behavior(EVERY_USE_GIVES_THE_PACKAGE_S_OWN_VALUE);
}

#[test]
fn a_loaded_root_keeps_the_objects_it_was_built_with() {
    let fixture = LinkedFixture::new(
        ("export(cumsum)\n", "cumsum <- function(...) 'linked'\n"),
        (
            "importFrom(linkdep, cumsum)\nexport(area, total, running)\n",
            r#"
pi <- 3
T <- 0
sum <- local({ kind <- "own"; function(...) kind })
area <- function() c(pi, T)
total <- function() sum(1, 2)
running <- function() cumsum(2)
"#,
        ),
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(
        "stopifnot(identical(linkroot::area(), c(3, 0)), identical(linkroot::total(), 'own'), identical(linkroot::running(), 'linked'))",
    );
}

#[test]
fn definition_operators_are_the_package_s_own() {
    let fixture = LinkedFixture::new(
        (
            "export('(', '=')\n",
            "`(` <- function(...) 'linked'\n`=` <- function(...) 'linked'\n",
        ),
        (
            "importFrom(linkdep, '(', '=')\nexport(grouped, assigned)\n",
            "grouped <- function() (1)\nassigned <- function() y = 1\n",
        ),
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(
        "for (time in 1:4) stopifnot(identical(linkroot::grouped(), 'linked'), identical(linkroot::assigned(), 'linked'))",
    );
}

#[test]
fn names_the_compiler_resolves_by_scope_keep_their_meaning() {
    let fixture = LinkedFixture::new(
        (
            "export(cumsum, length, sum, pi)\n",
            "cumsum <- function(...) 'linked'\nlength <- function(...) 'linked'\nsum <- 5\npi <- function() 'linked'\n",
        ),
        (
            "importFrom(linkdep, cumsum, length, sum, pi)\nexport(local_function, argument, over_import, skipped, called)\n",
            r#"
length <- structure(function(...) "root", stored = TRUE)
local_function <- function() { cumsum <- function(...) "local"; cumsum(2) }
argument <- function(cumsum) cumsum(2)
over_import <- function() length(1:3)
skipped <- function() c(sum(1, 2), sum)
called <- function() pi()
"#,
        ),
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(
        r#"
for (time in 1:4) stopifnot(
  identical(linkroot::local_function(), 'local'),
  identical(linkroot::argument(function(x) x), 2),
  identical(linkroot::over_import(), 'root'),
  identical(linkroot::skipped(), c(3, 5)),
  identical(linkroot::called(), 'linked')
)
"#,
    );
}

#[test]
fn data_loaded_after_compilation_stays_unknown_to_the_compiler() {
    let fixture = LinkedFixture::new(
        ("export(give)\n", "give <- function() 'linked'\n"),
        (
            "importFrom(linkdep, give)\nexport(area, given)\n",
            "area <- function() pi\ngiven <- function() give()\n",
        ),
    );
    fixture.save_root_sysdata("pi <- 3");
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior("stopifnot(identical(linkroot::area(), base::pi), identical(asNamespace('linkroot')$pi, 3), identical(linkroot::given(), 'linked'))");
}

#[test]
fn a_linked_function_never_reaches_another_installed_version() {
    let fixture = LinkedFixture::with_linked_base(
        ("export(cumsum)\n", "cumsum <- function(...) 'linked'\n"),
        (
            "importFrom(linkbase, cumsum)\nexport(repeated)\n",
            "repeated <- function() { for (i in 1:3) last <- cumsum(2); last }\n",
        ),
        (
            "importFrom(linkdep, repeated)\nexport(use)\n",
            "use <- function() repeated()\n",
        ),
    );
    assert_success(&fixture.build(), "build");
    let behavior = "for (time in 1:4) stopifnot(identical(linkroot::use(), 'linked'))";
    fixture.assert_behavior(behavior);
    fixture.assert_generated_behavior_beside(
        "linkbase",
        ("export(other)\n", "other <- function() 'other version'\n"),
        &format!("{behavior}\nstopifnot(!isNamespaceLoaded('linkbase'))"),
    );
}
