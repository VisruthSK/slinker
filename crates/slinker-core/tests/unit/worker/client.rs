use super::*;

#[test]
fn stale_protocol_files_do_not_block_worker_startup() {
    let stale = (0..64)
        .map(|index| {
            std::env::temp_dir().join(format!(
                "slinker-r-worker-{}-{index}.jsonl",
                std::process::id()
            ))
        })
        .filter(|path| std::fs::File::create_new(path).is_ok())
        .collect::<Vec<_>>();
    let created = (0..3).map(|_| protocol_file()).collect::<Vec<_>>();
    for path in stale {
        let _ = std::fs::remove_file(path);
    }
    for result in created {
        result.expect("a fresh protocol file");
    }
}

#[test]
fn worker_crash_context_identifies_exact_binding_request() {
    let request = WorkerRequest::Binding {
        request_id: 41,
        package: Some(PackageSpec {
            name: "fixture".into(),
            version: "1.0.0".into(),
            image_fingerprint: "abc123".into(),
            root: "fixture".into(),
        }),
        name: "bad".into(),
    };

    assert_eq!(
        request_context(&request),
        "request 41 binding bad of fixture 1.0.0 abc123"
    );
}

#[cfg(unix)]
#[test]
fn launcher_reports_the_resource_directories_a_full_r_session_sees() {
    let home = Command::new("R").arg("RHOME").output().expect("R RHOME");
    let r_home = std::path::PathBuf::from(String::from_utf8(home.stdout).unwrap().trim());
    let session = Command::new(crate::r_executable(&r_home).expect("R executable"))
        .args(["--slave", "--no-save", "--no-restore", "-e"])
        .arg("cat(Sys.getenv(c('R_SHARE_DIR', 'R_INCLUDE_DIR', 'R_DOC_DIR')), sep = '\\n')")
        .output()
        .expect("R session");
    let expected = String::from_utf8(session.stdout).unwrap();
    let reported = target_resource_directories(&r_home)
        .expect("resource directories")
        .into_iter()
        .map(|(_, directory)| directory.into_string().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(reported, expected.lines().collect::<Vec<_>>());
}
