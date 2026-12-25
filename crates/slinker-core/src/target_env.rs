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

/// Lets an R command see the given libraries and none of the user's own settings.
///
/// R falls back to the user's default library and startup files when these variables are
/// unset, so each one is set: `NULL` is R's value for no user library.
pub(crate) fn select_libraries<'a>(
    command: &mut Command,
    r_home: &Path,
    libraries: impl IntoIterator<Item = &'a Path>,
) {
    let libraries = libraries
        .into_iter()
        .map(|library| library.to_string_lossy())
        .collect::<Vec<_>>()
        .join(if cfg!(windows) { ";" } else { ":" });
    command
        .env("R_LIBS", libraries)
        .env("R_LIBS_USER", "NULL")
        .env_remove("R_LIBS_SITE")
        .env_remove("R_HOME");
    exclude_startup_files(command, r_home);
}

fn exclude_startup_files(command: &mut Command, r_home: &Path) {
    let absent = |name: &str| r_home.join("etc").join(name);
    command
        .env("R_ENVIRON_USER", absent("__slinker_no_user_Renviron__"))
        .env("R_PROFILE_USER", absent("__slinker_no_user_Rprofile__"));
}

pub(crate) fn exclude_settings(command: &mut Command, r_home: &Path) {
    exclude_startup_files(command, r_home);
    command.env(
        "R_PROFILE",
        r_home.join("etc").join("__slinker_no_Rprofile.site__"),
    );
    for variable in ["R_LIBS", "R_LIBS_USER", "R_LIBS_SITE"] {
        command.env_remove(variable);
    }
}

fn find_libraries(r_home: &Path, named: &[PathBuf]) -> crate::Result<Vec<PathBuf>> {
    let failed = |message: String| {
        Error::Analysis(format!(
            "could not find R's libraries: {message}{}",
            if named.is_empty() {
                "\nR runs the startup profile (`.Rprofile`) here; use `--lib` to name the libraries instead"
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
    exclude_startup_files(&mut command, r_home);
    if named.is_empty() {
        command.env_remove("R_PROFILE_USER");
    }
    for variable in ["R_HOME", "R_LIBS", "R_LIBS_USER", "R_LIBS_SITE"] {
        command.env_remove(variable);
    }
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
