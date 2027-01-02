#![allow(dead_code)]

pub mod installed_packages;
pub mod same_install;

use installed_packages::InstallSettings;
use slinker_core::WorkerExecutable;
use slinker_core::analysis::ANALYSIS_STACK_BYTES;
use slinker_core::cache::CacheLocation;
use slinker_core::session::SessionOptions;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub fn user_library_arguments() -> Vec<OsString> {
    std::env::var_os("R_LIBS_USER")
        .map(|libraries| {
            std::env::split_paths(&libraries)
                .flat_map(|library| [OsString::from("--lib"), library.into_os_string()])
                .collect()
        })
        .unwrap_or_default()
}

pub fn slinker(arguments: &[&OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slinker"))
        .args(arguments)
        .output()
        .expect("run slinker")
}

pub fn install_package(r_home: &Path, package: &Path, library: &Path) {
    install_packages(r_home, &[package], library);
}

pub fn install_packages(r_home: &Path, packages: &[&Path], library: &Path) {
    installed_packages::install(r_home, packages, library, &InstallSettings::default());
}

pub fn run_r(r_home: &Path, libraries: impl AsRef<OsStr>, expression: &str) {
    let output = run_r_output(r_home, libraries, expression);
    assert_success(&output, "target R expression");
}

pub fn run_r_output(r_home: &Path, libraries: impl AsRef<OsStr>, expression: &str) -> Output {
    let libraries = libraries.as_ref();
    r_script_output(r_home, expression, |command| {
        command
            .arg("--vanilla")
            .env("R_LIBS", libraries)
            .env("R_LIBS_USER", libraries)
            .env_remove("R_LIBS_SITE")
    })
}

pub fn run_r_with_site_profile(r_home: &Path, expression: &str) {
    let output = r_script_output(r_home, expression, |command| command.arg("--no-init-file"));
    assert_success(&output, "target R expression with site profile");
}

fn r_script_output(
    r_home: &Path,
    expression: &str,
    configure: impl FnOnce(&mut Command) -> &mut Command,
) -> Output {
    let script = tempfile::Builder::new()
        .suffix(".R")
        .tempfile()
        .expect("R script");
    fs::write(script.path(), expression).expect("write R script");
    let mut command = Command::new(r_executable(r_home));
    command.args(["--slave", "--no-save", "--no-restore"]);
    configure(&mut command)
        .arg("-f")
        .arg(script.path())
        .output()
        .expect("run target R")
}

pub fn on_analysis_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(ANALYSIS_STACK_BYTES)
            .spawn_scoped(scope, work)
            .expect("analysis thread")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

pub fn session_options(libraries: Vec<PathBuf>) -> SessionOptions {
    SessionOptions {
        libraries,
        external: Vec::new(),
        linked: Vec::new(),
        private_options: Vec::new(),
        threads: NonZeroUsize::new(4).expect("nonzero"),
        cache: CacheLocation::Disabled,
        worker_executable: WorkerExecutable::Standalone(env!("CARGO_BIN_EXE_slinker").into()),
        native_summaries: None,
    }
}

pub fn discover_r_home() -> PathBuf {
    let output = if cfg!(windows) {
        Command::new("cmd").args(["/c", "R RHOME"]).output()
    } else {
        Command::new("R").arg("RHOME").output()
    }
    .expect("R RHOME");
    assert_success(&output, "R RHOME");
    let home = String::from_utf8(output.stdout).expect("R home UTF-8");
    dunce::canonicalize(
        home.lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .expect("R home line")
            .trim(),
    )
    .expect("canonical R home")
}

pub fn r_executable(r_home: &Path) -> PathBuf {
    slinker_core::r_executable(r_home).expect("target R executable")
}

pub fn assert_success(output: &Output, operation: &str) {
    assert!(
        output.status.success(),
        "{operation} failed ({})\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

pub fn install_package_using(
    r_home: &Path,
    package: &Path,
    library: &Path,
    libraries: impl AsRef<OsStr>,
) {
    install_packages_using(r_home, &[package], library, libraries);
}

pub fn install_packages_using(
    r_home: &Path,
    packages: &[&Path],
    library: &Path,
    libraries: impl AsRef<OsStr>,
) {
    let settings = InstallSettings {
        libraries: Some(libraries.as_ref()),
        variable: None,
    };
    installed_packages::install(r_home, packages, library, &settings);
}

pub fn tree(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).expect("list").flatten() {
            if entry.path().is_dir() {
                pending.push(entry.path());
            } else {
                files.push((
                    entry
                        .path()
                        .strip_prefix(root)
                        .expect("relative")
                        .to_path_buf(),
                    fs::read(entry.path()).expect("read"),
                ));
            }
        }
    }
    files.sort();
    files
}

pub fn library_with(package: &str) -> PathBuf {
    let located = Command::new(r_executable(&discover_r_home()))
        .args([
            "--vanilla",
            "--slave",
            "-e",
            &format!("cat(dirname(find.package('{package}')))"),
        ])
        .output()
        .expect("locate the package");
    assert_success(&located, "locate the package");
    PathBuf::from(String::from_utf8_lossy(&located.stdout).trim())
}

pub struct LinkedFixture {
    directory: tempfile::TempDir,
    r_home: PathBuf,
    linked: PathBuf,
    external: Option<PathBuf>,
    root: PathBuf,
    external_needs_linked: bool,
    linked_base: Option<PathBuf>,
    install_variable: Option<(&'static str, &'static str)>,
}

impl LinkedFixture {
    pub fn new(linked: (&str, &str), root: (&str, &str)) -> Self {
        let directory = tempfile::tempdir().expect("fixture tempdir");
        let fixture = Self {
            r_home: discover_r_home(),
            linked: directory.path().join("linkdep"),
            external: None,
            external_needs_linked: false,
            linked_base: None,
            install_variable: None,
            root: directory.path().join("linkroot"),
            directory,
        };
        write_package(&fixture.linked, "linkdep", "tools", linked);
        write_package(&fixture.root, "linkroot", "linkdep", root);
        fixture
    }

    pub fn with_external(linked: (&str, &str), external: (&str, &str), root: (&str, &str)) -> Self {
        let mut fixture = Self::new(linked, root);
        let package = fixture.directory.path().join("extdep");
        write_package(&package, "extdep", "tools", external);
        write_package(&fixture.root, "linkroot", "linkdep, extdep", root);
        fixture.external = Some(package);
        fixture
    }

    pub fn with_linked_base(base: (&str, &str), linked: (&str, &str), root: (&str, &str)) -> Self {
        let mut fixture = Self::new(linked, root);
        let package = fixture.directory.path().join("linkbase");
        write_package(&package, "linkbase", "tools", base);
        fixture.declare_linked_imports("linkbase");
        fixture.linked_base = Some(package);
        fixture
    }

    pub fn reinstalled(self) -> Self {
        for library in ["original", "absent", "installed"] {
            fs::remove_dir_all(self.directory.path().join(library)).expect("installed library");
        }
        self
    }

    pub fn install_with(&mut self, name: &'static str, value: &'static str) {
        self.install_variable = Some((name, value));
    }

    pub fn save_root_sysdata(&self, code: &str) {
        self.save_sysdata(&self.root, code);
    }

    pub fn install_linked_file(&self, name: &str, contents: &str) {
        let directory = self.linked.join("inst");
        fs::create_dir_all(&directory).expect("inst directory");
        fs::write(directory.join(name), contents).expect("installed file");
    }

    pub fn save_linked_sysdata(&self, code: &str) {
        self.save_sysdata(&self.linked, code);
    }

    fn save_sysdata(&self, package: &Path, code: &str) {
        let path = package.join("R/sysdata.rda");
        let path = path.to_string_lossy().replace('\\', "/");
        run_r(
            &self.r_home,
            "",
            &format!(
                "data <- new.env(); local({{ {code} }}, data); save(list = ls(data), envir = data, file = '{path}')"
            ),
        );
    }

    pub fn declare_root_dependencies(&self, fields: &str) {
        let path = self.root.join("DESCRIPTION");
        let description = fs::read_to_string(&path).expect("DESCRIPTION");
        fs::write(path, description.replace("Imports: linkdep", fields)).expect("DESCRIPTION");
    }

    pub fn declare_linked_imports(&self, imports: &str) {
        let path = self.linked.join("DESCRIPTION");
        let description = fs::read_to_string(&path).expect("DESCRIPTION");
        fs::write(
            path,
            description.replace("Imports: tools", &format!("Imports: {imports}")),
        )
        .expect("DESCRIPTION");
    }

    pub fn make_external_depend_on_linked(&mut self) {
        let external = self.external.as_ref().expect("an External package");
        let path = external.join("DESCRIPTION");
        let description = fs::read_to_string(&path).expect("DESCRIPTION");
        fs::write(
            path,
            description.replace("Imports: tools", "Imports: linkdep"),
        )
        .expect("DESCRIPTION");
        self.external_needs_linked = true;
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn linked(&self) -> &Path {
        &self.linked
    }

    fn library(&self, name: &str, packages: &[&Path]) -> PathBuf {
        let library = self.directory.path().join(name);
        if !library.exists() {
            fs::create_dir(&library).expect("library");
            let mut packages = packages.to_vec();
            if let Some(external) = &self.external {
                let position = usize::from(self.external_needs_linked);
                packages.insert(position, external);
            }
            if let Some(base) = &self.linked_base
                && packages.contains(&self.linked.as_path())
            {
                packages.insert(0, base);
            }
            let settings = InstallSettings {
                libraries: None,
                variable: self.install_variable,
            };
            installed_packages::install(&self.r_home, &packages, &library, &settings);
        }
        library
    }

    pub fn build_library(&self) -> PathBuf {
        self.library("build", &[&self.linked])
    }

    pub fn output(&self) -> PathBuf {
        self.directory.path().join("generated")
    }

    pub fn path_for_r(&self, name: &str) -> String {
        self.directory
            .path()
            .join(name)
            .to_string_lossy()
            .replace('\\', "/")
    }

    pub fn build(&self) -> Output {
        self.build_with(&[])
    }

    pub fn build_with(&self, options: &[&str]) -> Output {
        let library = self.build_library();
        let output = self.output();
        let mut arguments = vec![
            "build".as_ref(),
            "--lib".as_ref(),
            library.as_os_str(),
            "--output".as_ref(),
            output.as_os_str(),
        ];
        arguments.extend(options.iter().map(OsStr::new));
        arguments.push(self.root.as_os_str());
        slinker(&arguments)
    }

    #[cfg(feature = "profile")]
    pub fn build_with_variable(&self, name: &str, value: &Path) -> Output {
        Command::new(env!("CARGO_BIN_EXE_slinker"))
            .arg("build")
            .arg("--lib")
            .arg(self.build_library())
            .arg("--output")
            .arg(self.output())
            .arg(&self.root)
            .env(name, value)
            .output()
            .expect("run slinker")
    }

    pub fn generated_code(&self) -> String {
        tree(&self.output().join("R"))
            .into_iter()
            .map(|(_, contents)| String::from_utf8(contents).expect("generated code"))
            .collect()
    }

    pub fn assert_generated_behavior(&self, behavior: &str) {
        let absent = self.library("absent", &[&self.output()]);
        run_r(&self.r_home, &absent, behavior);
    }

    pub fn assert_generated_behavior_beside(
        &self,
        name: &str,
        package: (&str, &str),
        behavior: &str,
    ) {
        let other = self.directory.path().join("other").join(name);
        write_package(&other, name, "tools", package);
        let library = self.library("beside", &[&other, &self.output()]);
        run_r(&self.r_home, &library, behavior);
    }

    pub fn assert_generated_behavior_beside_version(&self, version: &str, behavior: &str) {
        let other = self.directory.path().join("version").join("linkdep");
        write_package(&other, "linkdep", "tools", ("", "changed <- TRUE\n"));
        let path = other.join("DESCRIPTION");
        let description = fs::read_to_string(&path).expect("DESCRIPTION");
        fs::write(path, description.replace("1.0.0", version)).expect("DESCRIPTION");
        let library = self.library("beside-version", &[&other, &self.output()]);
        run_r(&self.r_home, &library, behavior);
    }

    pub fn assert_generated_behavior_beside_linked(
        &self,
        name: &str,
        package: (&str, &str),
        behavior: &str,
    ) {
        let other = self.directory.path().join("other").join(name);
        write_package(&other, name, "linkdep", package);
        let library = self.library("beside-linked", &[&self.linked, &other, &self.output()]);
        run_r(&self.r_home, &library, behavior);
    }

    pub fn assert_original_behavior(&self, behavior: &str) {
        let original = self.library("original", &[&self.linked, &self.root]);
        run_r(&self.r_home, &original, behavior);
    }

    pub fn assert_behavior(&self, behavior: &str) {
        self.assert_original_behavior(behavior);
        self.assert_generated_behavior_in_every_state(behavior);
    }

    pub fn assert_generated_behavior_in_every_state(&self, behavior: &str) {
        let installed = self.library("installed", &[&self.linked, &self.output()]);
        self.assert_generated_behavior(behavior);
        run_r(&self.r_home, &installed, behavior);
        run_r(
            &self.r_home,
            &installed,
            &format!("loadNamespace('linkdep'); {behavior}"),
        );
    }
}

fn write_package(root: &Path, name: &str, imports: &str, (namespace, code): (&str, &str)) {
    fs::create_dir_all(root.join("R")).expect("R directory");
    fs::write(
        root.join("DESCRIPTION"),
        format!(
            "Package: {name}\nVersion: 1.0.0\nTitle: Fixture {name}\nDescription: Generated linker test fixture.\nAuthors@R: person('A', 'B', email='a@example.com', role=c('aut','cre'))\nLicense: MIT\nEncoding: UTF-8\nImports: {imports}\n"
        ),
    )
    .expect("DESCRIPTION");
    fs::write(root.join("NAMESPACE"), namespace).expect("NAMESPACE");
    fs::write(root.join("R/code.R"), code).expect("R code");
}

pub const UNAUDITED_R: &str = "has no list of the functions in R";

pub fn build_native(command: impl Fn() -> Command, package: &str, summaries: &Path) -> Output {
    let build = |manifest: Option<&Path>| {
        let mut command = command();
        command.env_remove("SLINKER_NATIVE_SUMMARIES");
        if let Some(manifest) = manifest {
            command.env("SLINKER_NATIVE_SUMMARIES", manifest);
        }
        command.output().expect("run native build")
    };
    let result = build(None);
    let stderr = String::from_utf8_lossy(&result.stderr);
    if !stderr.contains(UNAUDITED_R) {
        return result;
    }
    let key = format!("package `{package}` version `1.0.0` image `");
    let fingerprint = stderr
        .split_once(&key)
        .and_then(|(_, rest)| rest.split('`').next())
        .unwrap_or_else(|| panic!("native audit key missing: {stderr}"));
    std::fs::write(
        summaries,
        format!(
            r#"{{"schema":1,"packages":[{{"package":"{package}","version":"1.0.0","origin":"installed","image_fingerprint":"{fingerprint}","components":[{{"component":"{package}","safety":"safe"}}]}}]}}"#
        ),
    )
    .expect("write the native summary");
    build(Some(summaries))
}

pub fn r_string(value: impl AsRef<OsStr>) -> String {
    r_text(&value.as_ref().to_string_lossy().replace('\\', "/"))
}

pub fn r_text(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}
