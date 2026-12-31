use crate::common::{discover_r_home, r_executable};
use slinker_core::base_classes::CREATED_BY_R;
use std::path::Path;
use std::process::Command;

#[test]
fn r_creates_only_the_classes_slinker_lists() {
    let known = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(known.path(), CREATED_BY_R.join("\n") + "\n").unwrap();
    let result = Command::new(r_executable(&discover_r_home()))
        .args(["--vanilla", "--no-echo", "-f"])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/r/base_classes.R"))
        .env("SLINKER_KNOWN_CLASSES", known.path())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
