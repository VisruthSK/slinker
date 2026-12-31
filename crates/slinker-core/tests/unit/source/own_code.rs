use super::*;

fn package(files: &[(&str, &str)]) -> (tempfile::TempDir, SourcePackage) {
    let directory = tempfile::tempdir().expect("package directory");
    let write = |path: &str, contents: &str| {
        let path = directory.path().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        fs::write(path, contents).expect("package file");
    };
    write("DESCRIPTION", "Package: own\nVersion: 1.0.0\n");
    write("NAMESPACE", "export(run)\n");
    write("R/run.R", "run <- function() 1L\n");
    for (path, contents) in files {
        write(path, contents);
    }
    let package = SourcePackage::read(directory.path()).expect("source package");
    (directory, package)
}

#[test]
fn code_r_would_evaluate_while_building_or_installing_is_found() {
    for (path, contents) in [
        (
            "DESCRIPTION",
            "Package: own\nVersion: 1.0.0\nRdMacros: other\n",
        ),
        ("NAMESPACE", "if (TRUE) export(run)\n"),
        ("NAMESPACE", "export(paste0('r', 'un'))\n"),
        ("NAMESPACE", "export(')', paste('run'), '(')\n"),
        ("NAMESPACE", "import(stats, except = c(sd))\n"),
        ("NAMESPACE", "export(r\"(run)\")\n"),
        ("NAMESPACE", "export(-run)\n"),
        ("man/run.Rd", "\\description{\\Sexpr{1 + 1}}\n"),
        ("man/macros/own.Rd", "\\newcommand{\\one}{1}\n"),
        ("data/numbers.R", "numbers <- 1\n"),
        ("R/sysdata.rda", ""),
        ("src/install.libs.R", ""),
        ("vignettes/run.Rmd", ""),
        ("inst/doc/run.R", ""),
        ("configure", ""),
        ("cleanup.win", ""),
        ("java/build.R", ""),
    ] {
        let (_directory, package) = package(&[(path, contents)]);
        assert!(
            runs_its_own_code(&package).expect("read package"),
            "{path}: {contents}"
        );
    }
}

#[test]
fn plain_packages_run_none_of_their_own_code() {
    let (_directory, package) = package(&[
        (
            "NAMESPACE",
            "# if (this) were code\nexport(run, \"%op%\")\nS3method(\"[\", own)\nS3method('if(', own)\nimportFrom(stats, sd)\n",
        ),
        ("man/run.Rd", "\\name{run}\n"),
        ("inst/note.txt", ""),
        ("tests/run.R", ""),
        ("README.md", ""),
        (".github/check.yml", ""),
    ]);
    assert!(!runs_its_own_code(&package).expect("read package"));
}
