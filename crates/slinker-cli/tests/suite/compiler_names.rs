use crate::common::{
    LinkedFixture, assert_success, discover_r_home, r_executable, run_r, run_r_with_site_profile,
};
use std::fs;
use std::process::Command;

const EVERY_USE_GIVES_THE_PACKAGE_S_OWN_VALUE: &str = r#"
namespace <- loadNamespace('linkroot')
tested <- strsplit(namespace$tested(), '\n', fixed = TRUE)[[1]]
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
imports <- parent.env(namespace)
left <- Filter(function(name) {
  value <- get(name, imports)
  is.function(value) && is.null(body(value)) && !is.primitive(value)
}, ls(imports, all.names = TRUE))
if (length(left)) stop('placeholders left: ', toString(left))
if (length(wrong)) stop(length(wrong), ' wrong: ', paste(wrong, collapse = '; '))
"#;

const EVERY_USE_IS_COMPILED: &str = r#"
compiler::enableJIT(0)
namespace <- loadNamespace('linkroot')
tested <- strsplit(namespace$tested(), '\n', fixed = TRUE)[[1]]
compiled <- vapply(seq_along(tested), function(index) {
  any(grepl('<bytecode', capture.output(print(namespace[[paste0('use', index)]]))))
}, NA)
stopifnot(identical(tested[!compiled], 'browser'))
"#;

fn generate(origin: &str, representation: &str) -> tempfile::TempDir {
    let folder = tempfile::tempdir().expect("generated code");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/suite/compiler_names.R");
    let output = Command::new(r_executable(&discover_r_home()))
        .args(["--vanilla", "--slave", "-f", script, "--args"])
        .arg(folder.path())
        .args([origin, representation])
        .output()
        .expect("list the names R's compiler treats specially");
    assert_success(&output, "list the names R's compiler treats specially");
    folder
}

fn names(list: &str) -> Vec<String> {
    let folder = generate("own", "source");
    let names = fs::read_to_string(folder.path().join(list)).expect(list);
    println!("{list}: {}", names.lines().collect::<Vec<_>>().join(" "));
    names.lines().map(str::to_owned).collect()
}

fn special_names(origin: &str, representation: &str) -> LinkedFixture {
    let folder = generate(origin, representation);
    let read = |name: &str| fs::read_to_string(folder.path().join(name)).expect(name);
    LinkedFixture::new(
        (&read("linked-namespace"), &read("linked-code")),
        (&read("root-namespace"), &read("root-code")),
    )
}

fn assert_own_values(fixture: &LinkedFixture) {
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(EVERY_USE_GIVES_THE_PACKAGE_S_OWN_VALUE);
    fixture.assert_behavior(&format!(
        "compiler::enableJIT(0)\n{EVERY_USE_GIVES_THE_PACKAGE_S_OWN_VALUE}"
    ));
    fixture.assert_behavior(EVERY_USE_IS_COMPILED);
}

#[test]
fn imported_functions_replace_the_compiler_s_own() {
    assert_own_values(&special_names("imported", "source"));
}

#[test]
fn imported_objects_replace_the_compiler_s_own() {
    assert_own_values(&special_names("imported", "stored"));
}

#[test]
fn root_functions_replace_the_compiler_s_own() {
    assert_own_values(&special_names("own", "source"));
}

#[test]
fn root_objects_replace_the_compiler_s_own() {
    assert_own_values(&special_names("own", "stored"));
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
fn assigning_with_an_operator_that_is_not_r_s_own_blocks() {
    for (operator, code) in [
        ("=", "{ y <- 0; y = 1 }"),
        ("<<-", "{ y <- 0; function() y <<- 1 }"),
    ] {
        let fixture = LinkedFixture::new(
            (
                &format!("export('{operator}')\n"),
                &format!("`{operator}` <- function(...) 'linked'\n"),
            ),
            (
                &format!("importFrom(linkdep, '{operator}')\nexport(assigned)\n"),
                &format!("assigned <- function() {code}\n"),
            ),
        );
        let output = fixture.build();
        assert!(!output.status.success());
        let report = String::from_utf8_lossy(&output.stderr);
        assert!(
            report.contains(&format!("`{operator}` is not base R's here")),
            "{report}"
        );
    }
}

#[test]
fn names_the_compiler_resolves_by_scope_keep_their_meaning() {
    let fixture = LinkedFixture::new(
        (
            "export(cumsum, length, pi)\n",
            "cumsum <- function(...) 'linked'\nlength <- function(...) 'linked'\npi <- function() 'linked'\n",
        ),
        (
            "importFrom(linkdep, cumsum, length, pi)\nexport(local_function, argument, over_import, called)\n",
            r#"
length <- structure(function(...) "root", stored = TRUE)
local_function <- function() { cumsum <- function(...) "local"; cumsum(2) }
argument <- function(cumsum) cumsum(2)
over_import <- function() length(1:3)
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
    let behavior = |expected: &str| {
        format!(
            "for (time in 1:4) stopifnot(identical(linkroot::area(), {expected}), identical(asNamespace('linkroot')$pi, 3), identical(linkroot::given(), 'linked'))"
        )
    };
    fixture.assert_behavior(&behavior("base::pi"));
    let mut fixture = fixture.reinstalled();
    fixture.install_with("R_COMPILE_PKGS", "0");
    fixture.assert_behavior(&behavior("3"));
}

#[test]
fn a_linked_function_never_reaches_another_installed_version() {
    let fixture = LinkedFixture::with_linked_base(
        (
            "export(cumsum, ordinary, renamed)\n",
            "cumsum <- ordinary <- renamed <- function(...) 'linked'\n",
        ),
        (
            "importFrom(stats, dnorm)\nimport(linkbase)\nexport(repeated, plain, density)\n",
            "repeated <- function() { for (i in 1:3) last <- cumsum(2); last }\nplain <- function() ordinary()\ndensity <- function() dnorm(0)\n",
        ),
        (
            "importFrom(stats, pnorm)\nimport(linkdep)\nimportFrom(linkbase, sum = renamed)\nexport(use)\n",
            "use <- function() c(repeated(), plain(), sum(1))\nchance <- function() c(density(), pnorm(0))\n",
        ),
    );
    fixture.declare_linked_imports("linkbase, stats");
    fixture.declare_root_dependencies("Imports: linkdep, linkbase, stats");
    assert_success(&fixture.build(), "build");
    let behavior = "for (time in 1:4) stopifnot(identical(linkroot::use(), rep('linked', 3)), identical(linkroot:::chance(), c(stats::dnorm(0), 0.5)))";
    fixture.assert_behavior(behavior);
    fixture.assert_generated_behavior_beside(
        "linkbase",
        ("export(other)\n", "other <- function() 'other version'\n"),
        &format!("{behavior}\nstopifnot(!any(c('linkbase', 'linkdep') %in% loadedNamespaces()))"),
    );
}

#[test]
fn names_left_out_of_the_comparison_break_the_original() {
    let directory = tempfile::tempdir().expect("packages");
    let library = directory.path().join("library");
    fs::create_dir(&library).expect("library");
    let unusable = names("unusable");
    assert!(!unusable.is_empty());
    let write = |package: &str, imports: &str, namespace: &str, code: &str| {
        let folder = directory.path().join(package);
        fs::create_dir_all(folder.join("R")).expect("package");
        fs::write(
            folder.join("DESCRIPTION"),
            format!("Package: {package}\nVersion: 1.0.0\nTitle: T\nDescription: D.\nLicense: MIT\n{imports}"),
        )
        .expect("DESCRIPTION");
        fs::write(folder.join("NAMESPACE"), namespace).expect("NAMESPACE");
        fs::write(folder.join("R/code.R"), code).expect("code");
        folder
    };
    let mut packages = Vec::new();
    for (index, name) in unusable.iter().enumerate() {
        packages.push(write(
            &format!("linkdep{index}"),
            "",
            &format!("export(\"{name}\")\n"),
            &format!("assign(\"{name}\", function(...) \"own\")\n"),
        ));
        packages.push(write(
            &format!("linkroot{index}"),
            &format!("Imports: linkdep{index}\n"),
            &format!("importFrom(linkdep{index}, \"{name}\")\n"),
            "use <- function() 1\n",
        ));
    }
    let r_home = discover_r_home();
    Command::new(r_executable(&r_home))
        .args(["CMD", "INSTALL", "--no-test-load", "--no-docs"])
        .arg(format!("--library={}", library.display()))
        .args(&packages)
        .output()
        .expect("R CMD INSTALL");
    run_r(
        &r_home,
        &library,
        &format!(
            "for (index in seq_len({}) - 1L) {{ loadNamespace(paste0('linkdep', index)); works <- tryCatch(identical(getNamespace(paste0('linkroot', index))$use(), 1), error = function(error) FALSE); if (works) stop('import ', index, ' works in the original') }}",
            unusable.len()
        ),
    );
}

#[test]
fn overriding_control_flow_blocks() {
    let blocked = names("blocked");
    let mut code = String::from("given <- function() give()\n");
    for (index, name) in blocked.iter().enumerate() {
        let arguments = match name.as_str() {
            "for" => "y, 1, 1",
            "return" | "repeat" | "{" | "(" => "1",
            "::" | ":::" => "stats, sd",
            "<<-" => "y, 1",
            _ => "1, 1",
        };
        code.push_str(&format!("use{index} <- function() `{name}`({arguments})\n"));
    }
    for name in &blocked {
        code.push_str(&format!("`{name}` <- function(...) \"own\"\n"));
    }
    let fixture = LinkedFixture::new(
        ("export(give)\n", "give <- function() 'linked'\n"),
        ("importFrom(linkdep, give)\nexportPattern('^use')\n", &code),
    );
    let output = fixture.build();
    assert!(!output.status.success());
    let report = String::from_utf8_lossy(&output.stderr);
    for (index, name) in blocked.iter().enumerate() {
        assert!(
            report.contains(&format!("linkroot::use{index}:")),
            "`{name}` is not blocked: {report}"
        );
    }
}

#[test]
fn a_root_installed_without_bytecode_keeps_its_own_values() {
    let fixture = LinkedFixture::new(
        ("export(cumsum)\n", "cumsum <- function(...) 'linked'\n"),
        (
            "importFrom(linkdep, cumsum)\nexport(use)\n",
            "pi <- 3\nmax <- 5\nuse <- function() list(pi, max, max(1, 2), cumsum(1))\n",
        ),
    );
    fixture.declare_root_dependencies("ByteCompile: false\nImports: linkdep");
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(
        "for (time in 1:4) stopifnot(identical(linkroot::use(), list(3, 5, 2, 'linked')))",
    );
}

#[test]
fn a_load_that_stops_halfway_can_be_repeated() {
    let fixture = LinkedFixture::new(
        ("export(cumsum)\n", "cumsum <- function(...) 'linked'\n"),
        (
            "importFrom(linkdep, cumsum)\nexport(use)\n",
            r#"
pi <- 3
use <- function() list(pi, cumsum(1))
.onLoad <- function(libname, pkgname) if (isTRUE(getOption("linkroot.stop"))) stop("halfway")
"#,
        ),
    );
    assert_success(&fixture.build(), "build");
    fixture.assert_behavior(
        r#"
options(linkroot.stop = TRUE)
failure <- tryCatch(loadNamespace('linkroot'), error = conditionMessage)
stopifnot(grepl('halfway', failure), !isNamespaceLoaded('linkroot'))
options(linkroot.stop = FALSE)
for (time in 1:4) stopifnot(identical(linkroot::use(), list(3, 'linked')))
"#,
    );
}

#[test]
fn loading_in_the_session_that_ran_the_code_leaves_no_placeholder() {
    let fixture = LinkedFixture::new(
        (
            "export(cumsum, note)\n",
            "cumsum <- function(...) 'linked'\nnote <- function() readLines(system.file('note.txt', package = 'linkdep'))\n",
        ),
        (
            "importFrom(linkdep, cumsum, note)\nexport(use)\n",
            "sum <- 5\nuse <- function() list(sum, sum(1, 2), cumsum(1), note())\n",
        ),
    );
    fixture.install_linked_file("note.txt", "from the file\n");
    assert_success(&fixture.build(), "build");
    run_r_with_site_profile(
        &discover_r_home(),
        &format!(
            r#"
package <- "{}"
pkgload::load_all(package, quiet = TRUE, helpers = FALSE)
stopifnot(
  identical(linkroot::use(), list(5, 3, "linked", "from the file")),
  !"sum" %in% ls(parent.env(asNamespace("linkroot")))
)
"#,
            fixture.output().to_string_lossy().replace('\\', "/")
        ),
    );
}

#[test]
fn linked_data_that_r_compiles_past_blocks() {
    let fixture = LinkedFixture::new(
        (
            "export(area, size)\n",
            "area <- function() pi\nsize <- function() width\n",
        ),
        (
            "importFrom(linkdep, area, size)\nexport(use)\n",
            "use <- function() c(area(), size())\n",
        ),
    );
    fixture.save_linked_sysdata("pi <- 3; width <- 4");
    fixture.assert_original_behavior("stopifnot(identical(linkroot::use(), c(base::pi, 4)))");
    let output = fixture.build();
    assert!(!output.status.success());
    let report = String::from_utf8_lossy(&output.stderr);
    assert!(
        report.contains("`linkdep` keeps `pi` in R/sysdata.rda") && !report.contains("`width`"),
        "{report}"
    );
}

#[test]
fn a_linked_load_hook_that_creates_what_r_compiles_past_blocks() {
    for write in [
        "assign('sum', own, envir = topenv())",
        "{ namespace <- topenv(); namespace$sum <- own }",
        "{ namespace <- topenv(); namespace[['sum']] <- own }",
    ] {
        let fixture = LinkedFixture::new(
            (
                "export(total)\n",
                &format!(
                    "total <- function() sum(1, 2)\nown <- function(...) 'own'\n.onLoad <- function(libname, pkgname) {write}\n"
                ),
            ),
            (
                "importFrom(linkdep, total)\nexport(use)\n",
                "use <- function() total()\n",
            ),
        );
        fixture.assert_original_behavior("stopifnot(identical(linkroot::use(), 3))");
        let output = fixture.build();
        assert!(!output.status.success());
        let report = String::from_utf8_lossy(&output.stderr);
        assert!(
            report.contains("`sum` is created after R has compiled"),
            "{report}"
        );
    }
}
