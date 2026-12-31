use std::fs::File;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const POLL: Duration = Duration::from_millis(100);

pub struct Limits {
    pub time: Duration,
    pub idle: Duration,
    pub memory: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(120),
            idle: Duration::from_secs(8),
            memory: 4 << 30,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Exited(std::process::ExitStatus),
    TimedOut,
    Idle,
    OutOfMemory,
}

pub struct Run {
    pub outcome: Outcome,
    pub elapsed: Duration,
    pub peak_memory: u64,
}

impl Run {
    pub fn describe(&self) -> String {
        let outcome = match self.outcome {
            Outcome::Exited(_) => "finished",
            Outcome::TimedOut => "TIMED OUT",
            Outcome::Idle => "STUCK (no CPU use)",
            Outcome::OutOfMemory => "OVER MEMORY LIMIT",
        };
        format!(
            "{outcome} in {:.1}s, peak {} MB",
            self.elapsed.as_secs_f64(),
            self.peak_memory >> 20
        )
    }
}

pub fn run(
    command: &mut Command,
    stdout: &Path,
    stderr: &Path,
    limits: &Limits,
) -> std::io::Result<Run> {
    let mut system = System::new().map_err(std::io::Error::other)?;
    let started = Instant::now();
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(File::create(stdout)?)
        .stderr(File::create(stderr)?)
        .spawn()?;
    let root = Pid::from_u32(child.id());
    let mut peak_memory = 0;
    let mut last_work = (0, Instant::now());
    let outcome = loop {
        if let Some(status) = child.try_wait()? {
            break Outcome::Exited(status);
        }
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_memory().with_cpu(),
        );
        let family = family(&system, root);
        let (memory, work) = family.iter().filter_map(|pid| system.process(*pid)).fold(
            (0, 0),
            |(memory, work), process| {
                (
                    memory + process.memory(),
                    work + process.accumulated_cpu_time(),
                )
            },
        );
        peak_memory = peak_memory.max(memory);
        if work != last_work.0 {
            last_work = (work, Instant::now());
        }
        let stopped = if memory > limits.memory {
            Outcome::OutOfMemory
        } else if last_work.1.elapsed() > limits.idle {
            Outcome::Idle
        } else if started.elapsed() > limits.time {
            Outcome::TimedOut
        } else {
            std::thread::sleep(POLL);
            continue;
        };
        for pid in family {
            if let Some(process) = system.process(pid) {
                process.kill();
            }
        }
        child.wait()?;
        break stopped;
    };
    Ok(Run {
        outcome,
        elapsed: started.elapsed(),
        peak_memory,
    })
}

fn family(system: &System, root: Pid) -> Vec<Pid> {
    let mut family = vec![root];
    let mut next = 0;
    while let Some(parent) = family.get(next).copied() {
        family.extend(
            system
                .processes()
                .iter()
                .filter(|(pid, process)| process.parent() == Some(parent) && !family.contains(pid))
                .map(|(pid, _)| *pid)
                .collect::<Vec<_>>(),
        );
        next += 1;
    }
    family
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(limits: &Limits) -> Outcome {
        let directory = tempfile::tempdir().expect("output directory");
        let mut command = if cfg!(windows) {
            let mut command = Command::new("ping");
            command.args(["-n", "30", "127.0.0.1"]);
            command
        } else {
            let mut command = Command::new("sleep");
            command.arg("30");
            command
        };
        run(
            &mut command,
            &directory.path().join("stdout"),
            &directory.path().join("stderr"),
            limits,
        )
        .expect("run")
        .outcome
    }

    #[test]
    fn a_stuck_process_is_stopped() {
        let limits = Limits {
            idle: Duration::from_secs(1),
            ..Limits::default()
        };
        assert_eq!(wait(&limits), Outcome::Idle);
    }

    #[test]
    fn a_process_over_its_memory_limit_is_stopped() {
        let limits = Limits {
            memory: 1,
            ..Limits::default()
        };
        assert_eq!(wait(&limits), Outcome::OutOfMemory);
    }
}
