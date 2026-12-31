use super::*;

pub(in crate::source) fn r_home() -> PathBuf {
    let output = if cfg!(windows) {
        Command::new("cmd").args(["/c", "R RHOME"]).output()
    } else {
        Command::new("R").arg("RHOME").output()
    }
    .expect("target R");
    assert!(output.status.success());
    PathBuf::from(String::from_utf8(output.stdout).unwrap().trim())
}

#[test]
fn snapshot_is_immutable_after_source_changes() {
    let source = tempfile::tempdir().expect("source tempdir");
    write_package(source.path());
    let snapshot = SourcePackageSnapshot::capture(source.path(), &r_home(), &[]).expect("snapshot");

    fs::write(source.path().join("R/f.R"), "f <- function() 2L\n").expect("mutate source");

    assert_eq!(
        fs::read_to_string(snapshot.root().join("R/f.R")).expect("frozen source"),
        "f <- function() 1L\n"
    );
}

fn write_package(root: &Path) {
    fs::create_dir(root.join("R")).expect("R directory");
    fs::write(
        root.join("DESCRIPTION"),
        "Package: fixture\nVersion: 1.0.0\nTitle: Fixture\nDescription: Source snapshot fixture.\nAuthor: A B\nMaintainer: A B <a@example.com>\nLicense: MIT\n",
    )
    .expect("DESCRIPTION");
    fs::write(root.join("NAMESPACE"), "export(f)\n").expect("NAMESPACE");
    fs::write(root.join("R/f.R"), "f <- function() 1L\n").expect("R source");
}

#[test]
fn help_pages_that_run_code_at_build_time_freeze_as_r_cmd_build_does() {
    let work = tempfile::tempdir().expect("work directory");
    let source = work.path().join("helpcode");
    fs::create_dir_all(source.join("man")).expect("man directory");
    fs::create_dir(source.join("R")).expect("R directory");
    fs::write(
        source.join("DESCRIPTION"),
        "Package: helpcode\nVersion: 1.0.0\nTitle: Fixture\nDescription: Fixture.\nLicense: MIT\nAuthor: Test\nMaintainer: Test <test@example.com>\n",
    )
    .expect("DESCRIPTION");
    fs::write(source.join("NAMESPACE"), "export(run)\n").expect("NAMESPACE");
    fs::write(source.join("R/run.R"), "run <- function() 1L\n").expect("R code");
    fs::write(
        source.join("man/run.Rd"),
        "\\name{run}\n\\alias{run}\n\\title{Run}\n\\description{\\Sexpr[stage=build,results=text]{paste(head(letters, 2), collapse = ' ')}}\n",
    )
    .expect("help page");
    let r_home = r_home();
    let built = std::process::Command::new(crate::r_executable(&r_home).expect("R executable"))
        .args(["CMD", "build", "--no-build-vignettes", "--no-manual"])
        .arg(&source)
        .current_dir(work.path())
        .output()
        .expect("R CMD build");
    assert!(built.status.success(), "{built:?}");
    let listing = std::process::Command::new("tar")
        .args(["-tzf", "helpcode_1.0.0.tar.gz"])
        .current_dir(work.path())
        .output()
        .expect("list the source archive");
    assert!(listing.status.success(), "{listing:?}");
    let expected = String::from_utf8(listing.stdout).expect("archive listing");
    let expected = expected
        .lines()
        .map(|line| line.trim_end_matches('\r').trim_start_matches("helpcode/"))
        .filter(|path| !path.is_empty() && !path.ends_with('/'))
        .collect::<Vec<_>>();
    assert!(expected.contains(&"build/partial.rdb"));

    let snapshot = SourcePackageSnapshot::capture(&source, &r_home, &[]).expect("snapshot");
    for path in expected {
        assert!(snapshot.root().join(path).is_file(), "missing {path}");
    }
}

#[test]
fn snapshot_skips_vcs_build_output_and_rbuildignore_entries() {
    let source = tempfile::tempdir().expect("source tempdir");
    write_package(source.path());
    for directory in [".git", "target", "renv", "notes"] {
        fs::create_dir(source.path().join(directory)).expect("excluded directory");
        fs::write(source.path().join(directory).join("file"), "x").expect("excluded file");
    }
    fs::write(source.path().join("scratch.R"), "x").expect("ignored file");
    fs::write(source.path().join("R/keep_scratch.R"), "y <- 1\n").expect("kept file");
    fs::write(
        source.path().join(".Rbuildignore"),
        "^notes$\n^target$\n^renv$\n\n^SCRATCH\\.R$\n",
    )
    .expect(".Rbuildignore");

    let snapshot = SourcePackageSnapshot::capture(source.path(), &r_home(), &[]).expect("snapshot");

    let root = snapshot.root();
    for excluded in [".git", "target", "renv", "notes", "scratch.R"] {
        assert!(!root.join(excluded).exists(), "{excluded} was copied");
    }
    assert!(root.join("R/keep_scratch.R").is_file());
    assert!(!root.join(".Rbuildignore").exists());
}

#[test]
fn snapshot_rejects_unparseable_rbuildignore_pattern() {
    let source = tempfile::tempdir().expect("source tempdir");
    write_package(source.path());
    fs::write(source.path().join(".Rbuildignore"), "(unclosed\n").expect(".Rbuildignore");

    let error =
        SourcePackageSnapshot::capture(source.path(), &r_home(), &[]).expect_err("invalid pattern");

    assert!(matches!(error, SourcePackageError::Build(_)));
}
