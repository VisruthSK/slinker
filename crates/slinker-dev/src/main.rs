mod census;
mod fixture;
mod guarded;
mod load;

use clap::{Args, Parser, Subcommand};
use fixture::{R, export_directive, exports, write_package};
use guarded::{Limits, Outcome, Run};
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const CHECKS_COMPLETED: &str = "com.github.pull_request.check_suite.status.changed.v1";
const LISTEN_TIMED_OUT: i32 = 8;

type Result<T> = std::result::Result<T, String>;

/// Development commands for slinker.
#[derive(Parser)]
#[command(name = "cargo dev")]
struct Cli {
    #[command(subcommand)]
    task: Task,
}

#[derive(Subcommand)]
enum Task {
    /// Use the repository's git hooks and report missing tools
    Setup,
    /// Check formatting and lints, printing only problems
    Check,
    /// Run tests with nextest, printing only failures: `cargo dev test load_hooks`
    Test {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        arguments: Vec<String>,
    },
    /// Count what blocks a package that uses PKG::FUNCTION, against the last run
    Blockers(Targets),
    /// Show what a package's load hook reaches, and what ignoring edges would clear
    Load {
        #[command(flatten)]
        target: Target,
        /// Ignore these edges: 'cli::err>*'
        #[arg(long = "cut", value_name = "FROM>TO")]
        cuts: Vec<load::Cut>,
        /// List every node still reached after all cuts
        #[arg(long)]
        nodes: bool,
        /// Show a shortest path from a load hook to this node after all cuts
        #[arg(long = "why", value_name = "NODE")]
        why: Vec<String>,
    },
    /// Compare original and generated behavior with the dependency absent, and with a decoy of it installed or loaded
    Probe {
        /// Code of the Linked package `dep`
        #[arg(long)]
        dep: String,
        /// Code of `dep2`, which `dep` imports
        #[arg(long)]
        dep2: Option<String>,
        /// Expression the Root returns, such as 'f(1)'
        #[arg(long)]
        run: String,
        /// Arguments for `slinker build`
        #[arg(last = true)]
        flags: Vec<String>,
    },
    /// Run PKG::FUNCTION repeatedly from an empty cache and report hangs, time and memory
    Cold {
        #[command(flatten)]
        target: Target,
        #[arg(long, default_value_t = 3)]
        runs: usize,
    },
    /// Analyze the packages in census.txt, or the named ones, and compare with the last run
    Census { packages: Vec<String> },
    /// Summarize the pull request's checks and print the errors of failed jobs
    Ci {
        /// Wait until no check is pending
        #[arg(long)]
        wait: bool,
    },
}

#[derive(Args)]
struct Target {
    /// PKG::FUNCTION
    target: Used,
    /// Arguments for slinker
    #[arg(last = true)]
    flags: Vec<String>,
}

#[derive(Args)]
struct Targets {
    /// PKG::FUNCTION
    #[arg(required = true)]
    targets: Vec<Used>,
    /// Print every blocker
    #[arg(long)]
    all: bool,
    /// Arguments for slinker
    #[arg(last = true)]
    flags: Vec<String>,
}

#[derive(Clone)]
struct Used {
    package: String,
    function: String,
}

impl std::str::FromStr for Used {
    type Err = &'static str;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        let (package, function) = value.split_once("::").ok_or("expected PKG::FUNCTION")?;
        Ok(Self {
            package: package.to_owned(),
            function: function.to_owned(),
        })
    }
}

impl std::fmt::Display for Used {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}::{}", self.package, self.function)
    }
}

fn main() -> ExitCode {
    match run(Cli::parse().task) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("cargo dev: {error}");
            ExitCode::from(2)
        }
    }
}

fn run(task: Task) -> Result<bool> {
    match task {
        Task::Setup => setup(),
        Task::Check => check(),
        Task::Test { arguments } => status(
            in_workspace("cargo")
                .args(["nextest", "run", "--all-features", "--no-fail-fast"])
                .args(["--status-level", "fail", "--final-status-level", "fail"])
                .args(["--failure-output", "final", "--cargo-quiet"])
                .args(arguments),
        ),
        Task::Blockers(targets) => blockers(&targets),
        Task::Load {
            target,
            cuts,
            nodes,
            why,
        } => load(&target, &cuts, nodes, &why),
        Task::Probe {
            dep,
            dep2,
            run,
            flags,
        } => probe(&dep, dep2.as_deref(), &run, &flags),
        Task::Cold { target, runs } => cold(&target, runs),
        Task::Census { packages } => census::run(&packages),
        Task::Ci { wait } => ci(wait),
    }
}

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn state() -> PathBuf {
    workspace().join("target/dev")
}

fn status(command: &mut Command) -> Result<bool> {
    command
        .status()
        .map(|status| status.success())
        .map_err(|error| error.to_string())
}

fn text(command: &mut Command) -> Result<String> {
    let output = command.output().map_err(|error| error.to_string())?;
    if output.stdout.is_empty() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn setup() -> Result<bool> {
    let hooks = status(in_workspace("git").args(["config", "core.hooksPath", ".githooks"]))?;
    let mut ready = hooks;
    for (tool, install) in [
        ("cargo-nextest", "cargo binstall cargo-nextest"),
        ("gh", "https://cli.github.com"),
        ("hyperfine", "cargo binstall hyperfine"),
        ("foil", "needed for benchmarks"),
    ] {
        if which::which(tool).is_err() {
            println!("missing {tool}: {install}");
            ready = false;
        }
    }
    Ok(ready)
}

fn in_workspace(program: &str) -> Command {
    let mut command = Command::new(program);
    command.current_dir(workspace());
    command
}

fn check() -> Result<bool> {
    let formatted = status(in_workspace("cargo").args(["fmt", "--all", "--", "--check"]))?;
    let linted = status(in_workspace("cargo").args([
        "clippy",
        "--quiet",
        "--all-targets",
        "--all-features",
        "--message-format",
        "short",
        "--",
        "-D",
        "warnings",
    ]))?;
    Ok(formatted && linted)
}

fn slinker() -> Result<PathBuf> {
    let messages = in_workspace("cargo")
        .args([
            "build",
            "--quiet",
            "--package",
            "slinker-cli",
            "--all-features",
        ])
        .args(["--message-format", "json-render-diagnostics"])
        .stderr(std::process::Stdio::inherit())
        .output()
        .map_err(|error| error.to_string())?;
    String::from_utf8_lossy(&messages.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|message| message["target"]["name"] == "slinker")
        .find_map(|message| message["executable"].as_str().map(PathBuf::from))
        .filter(|_| messages.status.success())
        .ok_or_else(|| "slinker does not build".into())
}

struct Checked {
    run: Run,
    document: Value,
    errors: String,
    graph: Value,
}

fn check_use(
    program: &Path,
    used: &Used,
    flags: &[String],
    cache: Option<&Path>,
) -> Result<Checked> {
    let work = tempfile::tempdir().map_err(|error| error.to_string())?;
    let root = work.path().join("devroot");
    let Used { package, function } = used;
    write_package(
        &root,
        "devroot",
        "0.0.1",
        &[package],
        &format!("importFrom({package}, {function})\nexport(use)\n"),
        &format!("use <- function(...) {function}(...)\n"),
    )?;
    let [stdout, stderr, graph] = ["stdout", "stderr", "graph"].map(|name| work.path().join(name));
    let default_cache = state().join("cache");
    let run = guarded::run(
        Command::new(program)
            .args(["check", "--json"])
            .args(flags)
            .arg(&root)
            .env("SLINKER_LOAD_GRAPH", &graph)
            .env("SLINKER_CACHE_DIR", cache.unwrap_or(&default_cache)),
        &stdout,
        &stderr,
        &Limits::default(),
    )
    .map_err(|error| error.to_string())?;
    let read = |path: &Path| fs::read_to_string(path).unwrap_or_default();
    Ok(Checked {
        run,
        document: serde_json::from_str(&read(&stdout)).unwrap_or_default(),
        errors: read(&stderr),
        graph: serde_json::from_str(&read(&graph)).unwrap_or_default(),
    })
}

type Blocker = (String, String);

fn found_blockers(checked: &Checked) -> Result<BTreeSet<Blocker>> {
    let groups = match checked.document["status"].as_str() {
        Some("ok") => return Ok(BTreeSet::new()),
        Some("blocked") => checked.document["groups"]
            .as_array()
            .ok_or("slinker reported blockers without groups")?,
        _ => {
            return Err(format!(
                "{}\n{}{}",
                checked.run.describe(),
                checked.document["message"].as_str().unwrap_or_default(),
                checked.errors
            ));
        }
    };
    let found = groups
        .iter()
        .flat_map(|group| group["blockers"].as_array().into_iter().flatten())
        .map(|blocker| {
            let field = |name: &str| blocker[name].as_str().unwrap_or("?").to_owned();
            let location = &blocker["location"];
            (
                field("code"),
                format!(
                    "{}::{}:{}:{} {}",
                    field("package"),
                    field("binding"),
                    location["line"],
                    location["column"],
                    field("message")
                ),
            )
        })
        .collect::<BTreeSet<_>>();
    if found.is_empty() {
        return Err("slinker reported a blocked package without blockers".into());
    }
    Ok(found)
}

fn blockers(targets: &Targets) -> Result<bool> {
    let program = slinker()?;
    let mut all_finished = true;
    for used in &targets.targets {
        let checked = check_use(&program, used, &targets.flags, None)?;
        let found = match found_blockers(&checked) {
            Ok(found) => found,
            Err(error) => {
                println!("{used}: {error}");
                all_finished = false;
                continue;
            }
        };
        let saved = state()
            .join("blockers")
            .join(format!("{}-{}.json", used.package, used.function));
        let previous = fs::read_to_string(&saved)
            .ok()
            .and_then(|text| serde_json::from_str::<BTreeSet<Blocker>>(&text).ok());
        let change = previous.as_ref().map_or_else(String::new, |previous| {
            format!(
                " (was {}: {} cleared, {} new)",
                previous.len(),
                previous.difference(&found).count(),
                found.difference(previous).count()
            )
        });
        println!("{used}: {} blockers{change}", found.len());
        let mut kinds = BTreeMap::<&str, usize>::new();
        for (code, _) in &found {
            *kinds.entry(code).or_default() += 1;
        }
        for (code, count) in kinds {
            println!("{count:>5} {code}");
        }
        for (code, blocker) in found.iter().filter(|blocker| {
            targets.all || previous.as_ref().is_some_and(|old| !old.contains(blocker))
        }) {
            println!("  {code}: {blocker}");
        }
        fs::create_dir_all(state().join("blockers"))
            .and_then(|()| fs::write(&saved, serde_json::to_string(&found).unwrap_or_default()))
            .map_err(|error| error.to_string())?;
    }
    Ok(all_finished)
}

fn load(target: &Target, cuts: &[load::Cut], nodes: bool, why: &[String]) -> Result<bool> {
    let checked = check_use(&slinker()?, &target.target, &target.flags, None)?;
    found_blockers(&checked)?;
    let graph = load::LoadGraph::read(&checked.graph).ok_or("slinker wrote no load graph")?;
    load::report(&graph, cuts);
    if nodes {
        println!("\nreached after all cuts:");
        for label in graph.reached_labels(cuts) {
            println!("  {label}");
        }
    }
    for label in why {
        match graph.path_to(cuts, label) {
            Some(path) => println!("\n{}", path.join(" > ")),
            None => println!("\n{label} is not reached"),
        }
    }
    Ok(true)
}

fn cold(target: &Target, runs: usize) -> Result<bool> {
    let program = slinker()?;
    let mut all_finished = true;
    for _ in 0..runs {
        let cache = tempfile::tempdir().map_err(|error| error.to_string())?;
        let checked = check_use(&program, &target.target, &target.flags, Some(cache.path()))?;
        all_finished &= matches!(checked.run.outcome, Outcome::Exited(_));
        println!("{}: {}", target.target, checked.run.describe());
    }
    Ok(all_finished)
}

fn probe(dep: &str, dep2: Option<&str>, expression: &str, flags: &[String]) -> Result<bool> {
    let r = R::discover()?;
    let program = slinker()?;
    let work = tempfile::tempdir().map_err(|error| error.to_string())?;
    let path = |name: &str| work.path().join(name);
    let sources = dep2
        .map(|code| ("dep2", &[][..], code))
        .into_iter()
        .chain([("dep", if dep2.is_some() { &["dep2"][..] } else { &[] }, dep)]);
    let mut linked = Vec::new();
    let mut decoys = Vec::new();
    for (name, imports, code) in sources {
        let names = exports(code);
        let namespace = export_directive(&names);
        let decoy = names
            .iter()
            .map(|function| {
                format!("{function} <- function(...) stop('used the installed {name}')\n")
            })
            .collect::<String>();
        linked.push(path(name));
        decoys.push(path("decoys").join(name));
        write_package(&path(name), name, "0.0.1", imports, &namespace, code)?;
        write_package(
            &path("decoys").join(name),
            name,
            "9.9.9",
            &[],
            &namespace,
            &decoy,
        )?;
    }
    write_package(
        &path("root"),
        "root",
        "0.0.1",
        &["dep"],
        &format!(
            "importFrom(dep, {})\nexport(run)\n",
            exports(dep).join(", ")
        ),
        &format!("run <- function() {expression}\n"),
    )?;
    let [linked, decoys] = [&linked, &decoys]
        .map(|sources: &Vec<PathBuf>| sources.iter().map(PathBuf::as_path).collect::<Vec<_>>());
    let [root, original, generated] = ["root", "original", "generated"].map(path);
    r.install(&linked, &original)?;
    let build = Command::new(&program)
        .args(["build", "--lib"])
        .arg(&original)
        .arg("--output")
        .arg(&generated)
        .args(flags)
        .arg(&root)
        .env("SLINKER_CACHE_DIR", path("cache"))
        .output()
        .map_err(|error| error.to_string())?;
    if !build.status.success() {
        let errors = String::from_utf8_lossy(&build.stderr);
        let errors = errors.split("  caused by:").next().unwrap_or_default();
        println!("blocked\n{}", errors.trim_end());
        return Ok(false);
    }
    let [absent, installed] = ["absent", "installed"].map(path);
    r.install(&[&root], &original)?;
    r.install(&[&generated], &absent)?;
    r.install(&[&decoys[..], &[&generated]].concat(), &installed)?;
    let observe = |library: &Path, before: &str| -> Result<(bool, String)> {
        let output = r.evaluate(
            library,
            &format!(
                "{before}value <- withVisible(tryCatch(root::run(), error = function(e) list(error = conditionMessage(e), call = conditionCall(e)))); str(value$visible); dput(value$value)"
            ),
        )?;
        let shown = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok((output.status.success(), shown))
    };
    let (completed, expected) = observe(&original, "")?;
    if !completed {
        return Err(format!("the original package does not run\n{expected}"));
    }
    let mut different = BTreeMap::<String, Vec<&str>>::new();
    for (state, library, before) in [
        ("absent", &absent, ""),
        ("installed", &installed, ""),
        ("loaded", &installed, "invisible(loadNamespace('dep')); "),
    ] {
        let (completed, actual) = observe(library, before)?;
        if completed && actual == expected {
            println!("same with dep {state}");
        } else {
            different.entry(actual).or_default().push(state);
        }
    }
    for (actual, states) in &different {
        println!("DIFFERENT with dep {}\n{actual}", states.join(", "));
    }
    if !different.is_empty() {
        println!("original\n{expected}");
    }
    Ok(different.is_empty())
}

fn pull_request_checks() -> Result<Vec<Value>> {
    let checks = text(in_workspace("gh").args(["pr", "checks", "--json", "name,bucket,link"]))?;
    serde_json::from_str(&checks).map_err(|error| error.to_string())
}

fn ci(wait: bool) -> Result<bool> {
    let mut checks = pull_request_checks()?;
    if wait {
        let url = text(in_workspace("gh").args(["pr", "view", "--json", "url", "--jq", ".url"]))?;
        while checks.iter().any(|check| check["bucket"] == "pending") {
            let heard = in_workspace("gh")
                .args(["event", "listen", "--resource", url.trim()])
                .args(["--event", CHECKS_COMPLETED, "--timeout", "5m"])
                .output()
                .map_err(|error| error.to_string())?;
            if !matches!(heard.status.code(), Some(0 | LISTEN_TIMED_OUT)) {
                return Err(String::from_utf8_lossy(&heard.stderr).into_owned());
            }
            checks = pull_request_checks()?;
        }
    }
    let mut buckets = BTreeMap::<&str, Vec<&Value>>::new();
    for check in &checks {
        buckets
            .entry(check["bucket"].as_str().unwrap_or("?"))
            .or_default()
            .push(check);
    }
    for (bucket, checks) in &buckets {
        let names = checks
            .iter()
            .filter_map(|check| check["name"].as_str())
            .collect::<Vec<_>>();
        println!("{bucket} {}: {}", names.len(), names.join(", "));
    }
    let noise = Regex::new(r"^\d{4}-\S+Z |\x1b\[[0-9;]*m").expect("log noise pattern");
    let problem =
        Regex::new(r"^error|panicked at|^\s+(FAIL|TIMEOUT|SIG\w+) \[").expect("problem pattern");
    let failed = buckets.get("fail").map_or(&[][..], Vec::as_slice);
    for check in failed {
        let Some(job) = check["link"]
            .as_str()
            .and_then(|link| link.rsplit_once("/job/"))
            .map(|(_, job)| job)
        else {
            continue;
        };
        println!("\n{}", check["name"].as_str().unwrap_or("?"));
        let log = text(in_workspace("gh").args([
            "api",
            "--allow-escape-sequences",
            &format!("repos/{{owner}}/{{repo}}/actions/jobs/{job}/logs"),
        ]))?;
        let lines = log
            .lines()
            .map(|line| noise.replace_all(line, ""))
            .collect::<Vec<_>>();
        let mut shown = BTreeSet::new();
        for (position, line) in lines.iter().enumerate() {
            let is_problem = problem.is_match(line);
            if is_problem && shown.len() < 60 {
                let context = if line.contains("panicked at") { 8 } else { 1 };
                shown.extend(position..(position + context).min(lines.len()));
            }
        }
        for position in shown {
            println!(
                "  {}",
                lines[position].chars().take(300).collect::<String>()
            );
        }
    }
    Ok(failed.is_empty())
}
