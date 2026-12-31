use super::*;

#[test]
fn a_changed_internal_r_function_stops_the_build_and_is_named() {
    let changes = ["replacement <- function(other) NULL", "replacement <- NULL"];
    for change in changes {
        let work = FreezeDirectory::new().expect("work directory");
        let script = format!(
            "local({{ {change}\ntools <- asNamespace('tools')\nunlockBinding('.install_packages', tools)\nassign('.install_packages', replacement, envir = tools) }})\n{FREEZE_AND_INSTALL}"
        );
        let r_home = crate::source::package::tests::r_home();
        let output = work
            .r_command(&r_home, &script)
            .expect("R command")
            .args(["source", "frozen", "DESCRIPTION", "staging", "library"])
            .output()
            .expect("run R");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(
            stderr.contains("changed tools:::.install_packages()"),
            "{stderr}"
        );
        assert!(work.frozen().read_dir().expect("frozen").next().is_none());
    }
}
