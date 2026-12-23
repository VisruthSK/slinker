use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type Result<T> = std::result::Result<T, String>;

pub struct R {
    program: PathBuf,
}

impl R {
    pub fn discover() -> Result<Self> {
        let home = match std::env::var_os("R_HOME") {
            Some(home) => PathBuf::from(home),
            None => {
                let output = Command::new(which::which("R").map_err(|error| error.to_string())?)
                    .arg("RHOME")
                    .output()
                    .map_err(|error| error.to_string())?;
                PathBuf::from(String::from_utf8_lossy(&output.stdout).trim())
            }
        };
        Ok(Self {
            program: home.join("bin/R"),
        })
    }

    pub fn install(&self, packages: &[&Path], library: &Path) -> Result<()> {
        fs::create_dir_all(library).map_err(|error| error.to_string())?;
        let output = Command::new(&self.program)
            .args(["CMD", "INSTALL", "--no-test-load"])
            .arg(format!("--library={}", library.display()))
            .args(packages)
            .output()
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    }

    pub fn evaluate(&self, library: &Path, expression: &str) -> Result<Output> {
        Command::new(&self.program)
            .args(["--vanilla", "--no-echo", "-e", expression])
            .env("R_LIBS", library)
            .output()
            .map_err(|error| error.to_string())
    }
}

pub fn write_package(
    root: &Path,
    name: &str,
    version: &str,
    imports: &[&str],
    namespace: &str,
    code: &str,
) -> Result<()> {
    let imports = if imports.is_empty() {
        String::new()
    } else {
        format!("Imports: {}\n", imports.join(", "))
    };
    let write = |path: &str, contents: &str| fs::write(root.join(path), contents);
    fs::create_dir_all(root.join("R"))
        .and_then(|()| {
            write(
                "DESCRIPTION",
                &format!(
                    "Package: {name}\nVersion: {version}\nTitle: Development Fixture\nDescription: Written by cargo dev.\nAuthors@R: person('A', 'B', email = 'a@example.com', role = c('aut', 'cre'))\nLicense: MIT\nEncoding: UTF-8\n{imports}"
                ),
            )
        })
        .and_then(|()| write("NAMESPACE", namespace))
        .and_then(|()| write("R/code.R", code))
        .map_err(|error| error.to_string())
}

pub fn exports(code: &str) -> Vec<String> {
    let assignment = Regex::new(r"(?m)^([A-Za-z][A-Za-z0-9._]*) *<- ").expect("assignment pattern");
    let mut names = assignment
        .captures_iter(code)
        .map(|captures| captures[1].to_owned())
        .collect::<Vec<_>>();
    names.dedup();
    names
}

pub fn export_directive(names: &[String]) -> String {
    format!("export({})\n", names.join(", "))
}
