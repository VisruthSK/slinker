use super::{assert_success, r_executable};
use slinker_core::Description;
use slinker_core::package::{Digest, tree_digest};
use std::ffi::OsStr;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Default)]
pub struct InstallSettings<'a> {
    pub libraries: Option<&'a OsStr>,
    pub variable: Option<(&'a str, &'a str)>,
}

pub fn install(r_home: &Path, packages: &[&Path], library: &Path, settings: &InstallSettings) {
    let reusable =
        settings.variable.is_none() && packages.iter().all(|package| result_is_reusable(package));
    if !reusable {
        return run_install(r_home, packages, library, settings);
    }
    for package in packages {
        let stored = StoredPackage::find(r_home, package, library, settings);
        if !stored.is_present() {
            run_install(r_home, &[package], library, settings);
            stored.keep(library);
        }
        stored.copy_into(library);
    }
}

pub fn run_install(r_home: &Path, packages: &[&Path], library: &Path, settings: &InstallSettings) {
    let mut command = Command::new(r_executable(r_home));
    command
        .envs(settings.variable)
        .args(["CMD", "INSTALL", "--no-test-load"])
        .arg(format!("--library={}", library.display()))
        .args(packages);
    if let Some(libraries) = settings.libraries {
        command.env("R_LIBS", libraries);
    }
    let output = command.output().expect("R CMD INSTALL");
    assert_success(&output, "R CMD INSTALL");
}

fn result_is_reusable(package: &Path) -> bool {
    package.join("DESCRIPTION").is_file()
        && ["src", "configure", "configure.win", "configure.ucrt"]
            .iter()
            .all(|compiled| !package.join(compiled).exists())
        && functions_named_in(package)
            .iter()
            .all(|name| !READS_OR_CHANGES_ITS_SURROUNDINGS.contains(&name.as_str()))
}

const READS_OR_CHANGES_ITS_SURROUNDINGS: &[&str] = &[
    ".Random.seed",
    ".libPaths",
    "R.home",
    "Sys.Date",
    "Sys.getenv",
    "Sys.getlocale",
    "Sys.getpid",
    "Sys.info",
    "Sys.setenv",
    "Sys.setlocale",
    "Sys.time",
    "Sys.timezone",
    "Sys.unsetenv",
    "attach",
    "commandArgs",
    "date",
    "detach",
    "dir",
    "dir.create",
    "dir.exists",
    "dput",
    "dump",
    "file",
    "file.append",
    "file.copy",
    "file.create",
    "file.exists",
    "file.info",
    "file.remove",
    "file.rename",
    "file.size",
    "find.package",
    "getOption",
    "getwd",
    "installed.packages",
    "interactive",
    "library",
    "list.files",
    "load",
    "loadNamespace",
    "loadedNamespaces",
    "normalizePath",
    "options",
    "packageDescription",
    "packageVersion",
    "path.package",
    "proc.time",
    "read.csv",
    "read.table",
    "readBin",
    "readChar",
    "readLines",
    "readRDS",
    "readline",
    "require",
    "requireNamespace",
    "rnorm",
    "runif",
    "sample",
    "save",
    "saveRDS",
    "scan",
    "search",
    "searchpaths",
    "sessionInfo",
    "set.seed",
    "setwd",
    "shell",
    "sink",
    "source",
    "sys.source",
    "system",
    "system.file",
    "system2",
    "tempdir",
    "tempfile",
    "unlink",
    "url",
    "write",
    "write.csv",
    "write.table",
    "writeBin",
    "writeChar",
    "writeLines",
];

fn functions_named_in(package: &Path) -> Vec<String> {
    let scripts = ["R", "data"]
        .iter()
        .flat_map(|directory| fs::read_dir(package.join(directory)).into_iter().flatten())
        .map(|entry| entry.expect("package file").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("R"))
        });
    std::iter::once(package.join("NAMESPACE"))
        .filter(|namespace| namespace.is_file())
        .chain(scripts)
        .flat_map(|path| {
            let code = fs::read(path).expect("package code");
            String::from_utf8_lossy(&code)
                .split(|character: char| !character.is_alphanumeric() && !"._".contains(character))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

struct StoredPackage {
    name: String,
    entry: PathBuf,
}

impl StoredPackage {
    fn find(r_home: &Path, package: &Path, library: &Path, settings: &InstallSettings) -> Self {
        let description =
            fs::read_to_string(package.join("DESCRIPTION")).expect("package DESCRIPTION");
        let name = Description::parse(&description)
            .package()
            .expect("package name")
            .as_str()
            .to_owned();
        let mut inputs = format!(
            "{name}\n{}\n{}\n{}\n",
            contents(package),
            contents(library),
            fs::read_to_string(r_home.join("library/base/DESCRIPTION")).expect("base DESCRIPTION"),
        );
        for given in settings.libraries.iter().flat_map(std::env::split_paths) {
            writeln!(inputs, "{}", contents(&given)).expect("write to a string");
        }
        for variable in ["R_LIBS", "R_LIBS_USER", "R_LIBS_SITE"] {
            let ambient = std::env::var_os(variable).unwrap_or_default();
            for ambient in std::env::split_paths(&ambient) {
                write_versions(&mut inputs, &ambient);
            }
        }
        write_versions(&mut inputs, &r_home.join("site-library"));
        write_versions(&mut inputs, &r_home.join("library"));
        let entry = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("installed")
            .join(&Digest::of(inputs).as_str()[..32]);
        Self { name, entry }
    }

    fn is_present(&self) -> bool {
        self.entry.is_dir()
    }

    fn keep(&self, library: &Path) {
        let store = self.entry.parent().expect("store directory");
        fs::create_dir_all(store).expect("store directory");
        let pending = tempfile::tempdir_in(store).expect("pending entry");
        copy_directory(&library.join(&self.name), &pending.path().join(&self.name));
        let pending = pending.keep();
        if let Err(error) = fs::rename(&pending, &self.entry) {
            fs::remove_dir_all(&pending).expect("pending entry");
            assert!(self.is_present(), "store {}: {error}", self.name);
        }
    }

    fn copy_into(&self, library: &Path) {
        fs::write(self.entry.join("used"), "").expect("mark the entry as used");
        let target = library.join(&self.name);
        if target.exists() {
            fs::remove_dir_all(&target).expect("replace the installed package");
        }
        copy_directory(&self.entry.join(&self.name), &target);
    }
}

fn contents(directory: &Path) -> String {
    if !directory.exists() {
        return "absent".into();
    }
    tree_digest(directory)
        .expect("directory contents")
        .as_str()
        .into()
}

fn write_versions(inputs: &mut String, library: &Path) {
    let mut versions = fs::read_dir(library)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|package| fs::read_to_string(package.path().join("DESCRIPTION")).ok())
        .map(|description| {
            let description = Description::parse(&description);
            format!(
                "{:?} {:?}",
                description.package().map(|name| name.as_str().to_owned()),
                description.version_parsed()
            )
        })
        .collect::<Vec<_>>();
    versions.sort();
    writeln!(inputs, "{versions:?}").expect("write to a string");
}

fn copy_directory(source: &Path, target: &Path) {
    fs::create_dir_all(target).expect("package directory");
    for entry in fs::read_dir(source).expect("package files") {
        let entry = entry.expect("package file");
        let target = target.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_directory(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy a package file");
        }
    }
}
