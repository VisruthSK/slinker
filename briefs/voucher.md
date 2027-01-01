# Voucher with fs Linked and cli External

Run `slinker analyze voucher --external cli`. With voucher 1.0.2, fs 2.1.0, cli 3.6.6
and R 4.6.2 on Windows, the following obligations overlap. Recheck them as retention changes.

| Area | What must be established |
| --- | --- |
| S4 | Preserve the class definitions for `fs_bytes`, `fs_path` and `fs_perms`, including references through private bindings. Account for `versionKey` external pointers and the global closure enclosure reported for `fs_perms`. |
| Activation | Preserve the first use of fs and its observable registration effects. Voucher lists fs in DESCRIPTION but has no namespace imports. |
| Registration | Resolve the computed method lookup in `fs::register_s3_method`, the package passed to `asNamespace` and the loaded-namespace check. Compare registration when the generic's package loads before and after fs. |
| Optional packages | Establish the target of `requireNamespace` in `fs::is_installed` and preserve the availability-dependent behavior of `fs::has_color` for crayon. Selecting crayon changes the dependency contract. |
| Native code | Audit the exact fs image for C-to-R callbacks. Keep blocking unaudited code. |

## First use of fs

In a fresh R session, loading voucher and calling
`voucher:::vouch_resolve_existing_file("explicit")` leave fs unloaded. Calling the same
function with `paths = R.home()` reaches `fs::file_exists`, loads fs and adds six
`pillar` load hooks in this version. Repeating the call adds none. Compare hook timing,
counts and dispatch against the original, including when real fs is already loaded.
Moving activation to voucher load changes the first two observations. A Linked package
used only as `fs::f` loads on its first call, so both should match.

## Acceptance

Run voucher's own tests in `crates/slinker-cli/tests/suite/cran_packages.rs` with fs Linked
and cli External. Compare the same build in all three installation states. Keep the
separate both-Linked blocker case until cli's runtime code evaluation is supported.
