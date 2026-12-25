use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const POLL: Duration = Duration::from_millis(50);

pub(super) struct Finished {
    pub(super) status: ExitStatus,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

/// Runs a command and returns nothing if it had to be stopped at the time limit.
pub(super) fn run_within(
    command: &mut Command,
    directory: &Path,
    limit: Duration,
) -> io::Result<Option<Finished>> {
    let stdout = directory.join("stdout");
    let stderr = directory.join("stderr");
    let started = Instant::now();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(File::create(&stdout)?)
        .stderr(File::create(&stderr)?)
        .spawn()?;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(Finished {
                status,
                stdout: fs::read(stdout)?,
                stderr: fs::read(stderr)?,
            }));
        }
        if started.elapsed() >= limit {
            stop_family(Pid::from_u32(child.id()));
            child.wait()?;
            return Ok(None);
        }
        std::thread::sleep(POLL);
    }
}

fn stop_family(root: Pid) {
    let mut system = System::new();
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
