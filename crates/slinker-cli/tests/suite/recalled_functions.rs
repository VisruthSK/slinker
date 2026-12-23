use crate::common::LinkedFixture;

#[test]
fn recall_can_pass_an_argument_no_visible_caller_passes() {
    let fixture = LinkedFixture::new(
        (
            "export(run)\n",
            r#"
helper <- function(x) paste("helped", x)
each <- function(f, again) {
  if (again) Recall("helper", FALSE) else unlist(lapply("a", f))
}
run <- function() each(function(x) x, TRUE)
"#,
        ),
        ("export(use)\n", "use <- function() linkdep::run()\n"),
    );
    let result = fixture.build();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(!fixture.output().exists());
    assert!(
        stderr.contains("not every caller of `each` is known to pass a function"),
        "{stderr}"
    );
}

#[test]
fn an_aliased_assign_can_replace_an_argument() {
    for alias in [
        "assign",
        "base::assign",
        "get('assign')",
        "getExportedValue('base', 'assign')",
    ] {
        let fixture = LinkedFixture::new(
            (
                "export(run)\n",
                &format!(
                    "helper <- function(x) paste('helped', x)\neach <- function(f) {{ set <- {alias}; set('f', 'helper'); unlist(lapply('a', f)) }}\nrun <- function() each(function(x) x)\n"
                ),
            ),
            ("export(use)\n", "use <- function() linkdep::run()\n"),
        );
        let result = fixture.build();
        assert!(!result.status.success(), "{alias} was accepted");
        assert!(!fixture.output().exists());
    }
}
