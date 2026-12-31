use crate::Error;
use crate::package::BindingName;
use crate::worker::client::WorkerClient;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const FIND_LIBRARIES: &str = include_str!("find_libraries.R");

/// Executable implementing slinker's `__r-worker` protocol.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum WorkerExecutable {
    /// The host dispatches `__r-worker` to `slinker_r_worker::run`.
    #[default]
    CurrentProcess,
    /// A separate slinker executable, for consumers that do not host the worker.
    Standalone(PathBuf),
}

impl WorkerExecutable {
    pub(crate) fn path(&self) -> crate::Result<PathBuf> {
        match self {
            Self::CurrentProcess => std::env::current_exe().map_err(|source| Error::Io {
                path: "<current-executable>".into(),
                source,
            }),
            Self::Standalone(path) => std::path::absolute(path).map_err(|source| Error::Io {
                path: path.clone(),
                source,
            }),
        }
    }
}

const LIBRARY_VARIABLES: [&str; 3] = ["R_LIBS", "R_LIBS_USER", "R_LIBS_SITE"];

const SETTINGS: &[&str] = &[
    "R_ALWAYS_INSTALL_TESTS",
    "R_DISABLE_BYTECODE",
    "R_ENABLE_JIT",
    "R_JIT_STRATEGY",
    "R_MIN_JIT_SCORE",
    "R_PACKAGE_DIR",
    "R_TESTS",
    "R_USEMETHOD_FORWARD_LOCALS",
];

const SETTING_PREFIXES: &[&str] = &[
    "_R_",
    "R_BUILD_",
    "R_COMPILE",
    "R_DEFAULT_",
    "R_INSTALL_",
    "R_KEEP_PKG_",
];

pub(crate) fn select_libraries<'a>(
    command: &mut Command,
    r_home: &Path,
    libraries: impl IntoIterator<Item = &'a Path>,
) {
    use_clean_settings(command, r_home);
    let libraries = libraries
        .into_iter()
        .map(|library| library.to_string_lossy())
        .collect::<Vec<_>>()
        .join(if cfg!(windows) { ";" } else { ":" });
    command
        .env("R_LIBS", libraries)
        .env("R_LIBS_USER", "NULL")
        .env_remove("R_HOME");
}

pub(crate) fn use_clean_settings(command: &mut Command, r_home: &Path) {
    let changes_r = |name: &str| {
        let name = name.to_ascii_uppercase();
        SETTINGS.contains(&name.as_str())
            || SETTING_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix))
    };
    for (variable, _) in std::env::vars_os() {
        if variable.to_str().is_some_and(changes_r) {
            command.env_remove(variable);
        }
    }
    for variable in LIBRARY_VARIABLES {
        command.env_remove(variable);
    }
    for file in [
        "R_ENVIRON",
        "R_ENVIRON_USER",
        "R_PROFILE",
        "R_PROFILE_USER",
        "R_BUILD_ENVIRON",
    ] {
        command.env(
            file,
            r_home.join("etc").join(format!("__slinker_no_{file}__")),
        );
    }
}

fn find_libraries(r_home: &Path, named: &[PathBuf]) -> crate::Result<Vec<PathBuf>> {
    let failed = |message: String| {
        Error::Analysis(format!(
            "could not find R's libraries: {message}{}",
            if named.is_empty() {
                "\nR runs the startup files, such as `.Rprofile`, here; use `--lib` to name the libraries instead"
            } else {
                ""
            }
        ))
    };
    let io = |source: std::io::Error| failed(source.to_string());
    let executable = r_executable(r_home)
        .ok_or_else(|| failed(format!("no executable under {}", r_home.display())))?;
    let work = tempfile::Builder::new()
        .prefix("slinker-libraries-")
        .tempdir()
        .map_err(io)?;
    let script = work.path().join("find.R");
    let found = work.path().join("found.txt");
    std::fs::write(&script, FIND_LIBRARIES).map_err(io)?;
    let mut command = Command::new(executable);
    if named.is_empty() {
        for variable in LIBRARY_VARIABLES {
            command.env_remove(variable);
        }
    } else {
        use_clean_settings(&mut command, r_home);
        command.env("R_DEFAULT_PACKAGES", "NULL");
    }
    command.env_remove("R_HOME");
    let output = command
        .args(["--no-save", "--no-restore", "--no-echo", "-f"])
        .arg(&script)
        .arg("--args")
        .arg(&found)
        .args(named)
        .stdin(Stdio::null())
        .output()
        .map_err(io)?;
    let libraries = std::fs::read_to_string(&found).unwrap_or_default();
    if !output.status.success() || libraries.is_empty() {
        return Err(failed(format!(
            "R stopped first ({})\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim_end()
        )));
    }
    Ok(libraries.lines().map(PathBuf::from).collect())
}

pub fn r_executable(r_home: &Path) -> Option<PathBuf> {
    [
        r_home.join("bin/x64/R.exe"),
        r_home.join("bin/R.exe"),
        r_home.join("bin/R"),
    ]
    .into_iter()
    .find(|path| path.is_file())
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Target {
    pub r_version: String,
    pub os: String,
    pub arch: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetEnvironment {
    pub r_home: PathBuf,
    pub target: Target,
    pub libraries: Vec<PathBuf>,
    pub base_bindings: BTreeSet<BindingName>,
    pub base_values: BTreeSet<BindingName>,
    pub compiler_names: BTreeSet<BindingName>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetEnvironmentRequest {
    pub r_home: PathBuf,
    pub ahead: Option<PathBuf>,
    pub libraries: Vec<PathBuf>,
    pub worker_executable: WorkerExecutable,
}

pub(crate) struct SettledTarget {
    pub(crate) r_home: PathBuf,
    pub(crate) libraries: Vec<PathBuf>,
    worker_executable: WorkerExecutable,
}

impl SettledTarget {
    pub(crate) fn capture_worker(
        &self,
    ) -> Result<(TargetEnvironment, WorkerClient), TargetEnvironmentError> {
        WorkerClient::capture_target(
            self.r_home.clone(),
            self.libraries.clone(),
            &self.worker_executable,
        )
        .map_err(TargetEnvironmentError)
    }
}

impl TargetEnvironmentRequest {
    pub fn new(r_home: impl Into<PathBuf>) -> Self {
        Self {
            r_home: r_home.into(),
            ahead: None,
            libraries: Vec::new(),
            worker_executable: WorkerExecutable::default(),
        }
    }

    pub fn capture(self) -> Result<TargetEnvironment, TargetEnvironmentError> {
        self.settle()?.capture_worker().map(|(target, _)| target)
    }

    pub(crate) fn settle(self) -> Result<SettledTarget, TargetEnvironmentError> {
        let mut libraries =
            find_libraries(&self.r_home, &self.libraries).map_err(TargetEnvironmentError)?;
        if let Some(ahead) = self.ahead {
            libraries.retain(|library| *library != ahead);
            libraries.insert(0, ahead);
        }
        Ok(SettledTarget {
            r_home: self.r_home,
            libraries,
            worker_executable: self.worker_executable,
        })
    }
}

#[derive(Debug)]
pub struct TargetEnvironmentError(Error);

impl fmt::Display for TargetEnvironmentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "target-environment capture failed: {}", self.0)
    }
}

impl std::error::Error for TargetEnvironmentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}
