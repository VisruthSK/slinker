use crate::common::{discover_r_home, r_executable};
use slinker_core::base_classes::{
    APPLIERS, BINDERS, CLASSLESS, CONDITIONS, FAMILIES, HOLDERS, OPTION_CONSUMERS,
};
use std::path::Path;
use std::process::Command;

#[test]
fn base_functions_create_only_the_classes_slinker_lists() {
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/r");
    let inputs = tempfile::tempdir().unwrap();
    let declared = CLASSLESS
        .iter()
        .copied()
        .chain(APPLIERS.iter().map(|applier| applier.name))
        .chain(BINDERS.iter().map(|(name, ..)| *name))
        .chain(OPTION_CONSUMERS.iter().map(|consumer| consumer.name))
        .map(str::to_owned)
        .chain(
            HOLDERS
                .iter()
                .map(|holder| format!("{} {}", holder.name, holder.classes.join(" "))),
        )
        .collect::<std::collections::BTreeSet<_>>();
    let families = std::iter::once(format!("condition {}", CONDITIONS.join(" ")))
        .chain(
            FAMILIES
                .iter()
                .map(|family| format!("{} {}", family[0], family.join(" "))),
        )
        .collect::<Vec<_>>();
    let write = |name: &str, lines: Vec<String>| {
        let path = inputs.path().join(name);
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        path
    };
    let result = Command::new(r_executable(&discover_r_home()))
        .args(["--vanilla", "--no-echo", "-f"])
        .arg(scripts.join("base_classes.R"))
        .env(
            "SLINKER_DECLARED",
            write("declared", declared.into_iter().collect()),
        )
        .env("SLINKER_FAMILIES", write("families", families))
        .env(
            "SLINKER_PLAIN_INTERNALS",
            scripts.join("plain_internals.txt"),
        )
        .env("SLINKER_PINNED", scripts.join("reviewed_functions.txt"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
