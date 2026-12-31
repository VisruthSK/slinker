use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const POLL: Duration = Duration::from_millis(50);

pub(super) struct Finished {
    pub(super) status: Option<ExitStatus>,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

/// Runs a command. One that had to be stopped at the time limit has no exit status.
pub(super) fn run_within(
    command: &mut Command,
    directory: &Path,
    limit: Duration,
) -> io::Result<Finished> {
    let stdout = directory.join("stdout");
    let stderr = directory.join("stderr");
    let mut system = System::new().map_err(io::Error::other)?;
    let started = Instant::now();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(File::create(&stdout)?)
        .stderr(File::create(&stderr)?)
        .spawn()?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if started.elapsed() >= limit {
            stop_family(&mut system, Pid::from_u32(child.id()));
            child.wait()?;
            break None;
        }
        std::thread::sleep(POLL);
    };
    Ok(Finished {
        status,
        stdout: fs::read(stdout)?,
        stderr: fs::read(stderr)?,
    })
}

fn stop_family(system: &mut System, root: Pid) {
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let mut family = vec![root];
    let mut next = 0;
    while let Some(parent) = family.get(next).copied() {
        let children: Vec<Pid> = system
            .processes()
            .iter()
            .filter(|(pid, process)| process.parent() == Some(parent) && !family.contains(pid))
            .map(|(pid, _)| *pid)
            .collect();
        family.extend(children);
        next += 1;
    }
    for pid in family {
        if let Some(process) = system.process(pid) {
            process.kill();
        }
    }
}
