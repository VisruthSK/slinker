# slinker plan

This file is the forward plan: what remains and how to know each piece is done. It does not
describe what the code already does (`docs/` documents behavior). Delete finished items instead
of turning them into status notes. Breaking changes are always allowed: any item may delete or
reshape APIs, IR types, CLI flags, formats, and tests.

## Goal

`slinker build .` turns an R source package into another source package whose dependencies are
linked into it. The result behaves exactly like the original, whether or not its Linked
dependencies are installed. The primary workflow is slinking in CI, so correctness comes before
coverage. Anything slinker cannot prove is a blocker; `declare(slinker(...))` lets an author state a
missing fact.

## Decided

- Soundness first. Coverage work waits until known ways a successful build can diverge are closed.
  Correct results outrank speed. Fixing an unsound proof may block packages that built before; report
  which ones.
- Follow Oak. Language facts come from Oak wherever it supplies them. Where it cannot establish one,
  slinker blocks and the gap becomes an Oak handoff in `fixes.md`; it does not keep a local guess.
- Work is organized as tracks, not a global stage order. "Next up" below is the current pick. Every
  change in any track also leaves the code it touches cleaner, including pruning tests that pin
  obsolete details of the area it reworks.
- Retained object graphs stay R-serialized payload bundles; the IR describes and bounds them
  instead of modeling their allocations. Functions that can be written faithfully as R source are
  emitted as ordinary definitions in per-package files under `R/`, so generated packages stay
  readable; only the remaining objects use bundles.
- Linked namespaces are registered under private names, so a slinked package never occupies or
  reaches the real package's name. Slinking testthat stays a later milestone.
- A Linked namespace reports its original name (`getNamespaceName`, `environmentName`,
  `.packageName`, function printing). Code that turns that name back into a namespace or package
  query is rewritten to the private namespace or blocked.
- Everything linked code addresses by package name is rewired to the private namespace. Registries
  keyed by something else stay shared and the residual divergence is documented in `docs/semantics.md`.
- In-session serialization of Linked-namespace references is documented, not detected.
- Linked lazy-loaded datasets are carried into the generated package only as ordinary data. Saved functions, environments, and unsupported objects, including nested attributes, must block; the missing enforcement is recorded in `fixes.md`.
- Preserve installed function objects rather than relying on deparse as their construction authority.
  Analysis still uses Air/Oak syntax facts. Original comments, layout, and srcrefs remain outside the goal.
- Native linking remains supported. Simplify DLL copying, loading, and symbol handling while preserving private-copy behavior and checked callback obligations.
- Performance is tracked with benchmarks run in CI, without fixed budgets.

## Rules

- `ProgramIr` is the only semantic construction authority. The materializer executes it and never
  rediscovers semantics. Provenance never influences construction or finalization.
- Only `PureRStatic::check` creates a `BuildableProgram`. A known-unsupported operation fails in
  analysis or preflight, never during materialization.
- Anything unproven is a blocker. Only sound rules and declarations accept behavior; never add a
  heuristic.
- Delete a replaced API, representation, flag, or format in the same change. Keep tests that prove
  semantic invariants; rewrite tests that pin obsolete details.
- Discover R with `R RHOME` (through `PATHEXT`), `R_HOME` only as a
  fallback, and never pass `R_HOME` to an R frontend.
- Benchmarks never run in parallel, never use `target-cpu=native` or other `RUSTFLAGS`, and disable
  the analysis cache unless the benchmark is explicitly the warm-cache case.
- Commit without any Claude co-author or session trailer. Keep CI green; when Actions cannot run,
  run the gate on Linux through WSL.

## Invariants

- One frozen invocation: source snapshot, target R, ordered library universe, exact package images,
  absence, native-summary input, and Root/Linked/External roles. A changed image aborts the build.
- `PackageIdentity`, `PackageLocation`, and `PackageId` stay distinct; location is never identity.
- Worker-local object labels never escape their inspection epoch.
- Lifecycle stays executable: `.onLoad` is never precomputed, and no effect runs twice.
- Retention is not evidence of a complete caller set. S3 narrowing and default specialization consume
  one settled caller-coverage fact; unknown/unclassified uses keep it open.
- Every retained namespace/resource use is discharged as a preserved operation, checked relocation,
  or blocker. Discovery order and cache state cannot silently leave a required rewrite absent.
- Generated NAMESPACE never imports a Linked package; generated DESCRIPTION declares every External
  requirement as a checked intersection.
- Linked namespaces reproduce the original name universe and export table; removed bindings are
  stubs that fail loudly.
- Generated support must not change admitted Root namespace observations. Temporary hooks restore
  the original state, and persistent support cannot be presumed invisible merely because its names
  are reserved.
- Installation independence: a slinked package behaves identically whether its Linked packages are
  absent, installed, or loaded. The only allowed exceptions are the residual divergences
  `docs/semantics.md` documents.
- A failed build publishes nothing that looks complete.
- Preflight owns generated syntax and path validation. The writer receives checked artifacts and
  cannot consult a worker, installed-package state, or inspection/safety records to make decisions.

## Regression corpus

Keep passing: `crates/slinker-cli/tests/build_materializer.rs` (synthetic fixtures, vendored `praise`/`pkgconfig`);
`crates/slinker-cli/tests/soundness.rs` (computed call blockers, operator lookup, structural payload members, passive datasets, default fidelity, foreign enclosures, closure attributes, and runtime-support collisions);
`crates/slinker-cli/tests/cran_packages.rs` (`rebus.numbers`, `represtools`, `rslurm`, and `here` verify their original suites and block on unproven `do.call` targets; restore their generated-package installation-independence checks only after a sound callable proof or declaration covers those targets; `pkgcond`, `doubt`,
`config`, `qrcode` (unselected optional packages), and `voucher` with cli and fs Linked block with their
exact unproven behavior until a sound rule covers it); `crates/slinker-cli/tests/harp_runtime.rs` (target-R relocation verification accepts exactly the planned
replacements and rejects parseable unplanned changes and malformed rewrites). Each item adds its own
acceptance cases here.

`crates/slinker-cli/tests/source_ownership.rs` covers installation inputs, R exclusions, configure outputs, source-native audits, hook-free inspection, generated paths, publication failures, shadow-proof Root/Linked assignments, and reserved NAMESPACE names through source and tarball installation. `crates/slinker-cli/tests/native_soundness.rs` compares native argument validation, interface identity, registration classes, `.External2` isolation, and companion files against original R; unpreserved compiled pointer arity blocks before publication. `crates/slinker-cli/tests/resolved_calls.rs` also covers the direct External caller-frame reflection blocker. `crates/slinker-core/tests/image_identity.rs` guards fingerprint framing. Preserve repeated-startup and thread/cache determinism regressions alongside these cases.

## Next up

1. Track I: finish semantic ownership in Air/Oak. Replace the remaining local language-analysis mechanisms, not just the source scanner. The component inventory and API gaps are in `fixes.md` under "Air/Oak ownership inventory".
2. Track K: support S4 class objects and closed generics, with voucher (fs Linked) as the milestone.
3. Track H: measure worker phases and semantic coordination after the correctness oracles are fixed. Public explanation simplification is an independent optional schema change.

---

## Track K: Object systems and closed-world dispatch

First milestone: slink voucher with fs Linked and cli External. It covers S4 class objects, audited
native code, a load hook, and computed lookups in a small package with its own tests. Voucher with
cli Linked as well is a later milestone, because cli evaluates code it builds at run time.

### Closed-world declarations (#2)

`s3()` already declares the exact class vectors a binding can hold, and a generic keeps only matching
methods when every call passes a declared class. Remaining:

- Let an author close a generic: name every class it can receive, once, for all of its calls,
  instead of annotating each function that calls it.
- Let a Root author state such facts about Linked code, whose source they cannot annotate. Decide
  where these live and tie each one to the exact package version it describes.
- Extend declared classes to S4, S7, and R6 as each system gains support, one constructor per system.
- Declarations are trusted: they state what analysis cannot prove. Low priority: an opt-in debugging
  check in the generated package that raises an error when a dispatched value breaks its declaration.
  It is off by default and must not force an argument earlier than the original does.
- A closed world covers only the calls the generated package makes. Methods another package registers
  on an External generic stay visible, and a declaration must not claim otherwise.

### S4 (#8)

- Represent class definitions, generics, method tables, validity and initialize methods, class
  unions, and `setOldClass` registrations, and retain them by demand. Today any S4 object blocks.
- Give Linked classes an identity that cannot collide with the real package's when both are loaded.
  `class(x)`, `is()`, `isVirtualClass()`, and `show()` must report what the original reports.
- Decide what happens to S4 objects saved by the original package and read by the generated one, and
  the reverse.

### R6 (#7)

- Retain generators with their methods, active bindings, private members, and inheritance across
  Linked packages. A parent class is looked up when an object is created, so that lookup must reach
  the private copy.
- Keep whole classes at first. `self$name` and `private$name` prune members only with proof that no
  computed access exists.

### S7 (#4)

- Retain classes, properties, generics, and methods, including methods S7 registers at load through
  `S7::methods_register()` on S3, S4, and External generics.
- Preserve the package-qualified class names S7 dispatches on, without colliding with the real package.

Order: S4 first, because voucher needs it; then closed generics; then R6 and S7. Each system is
separate work, and a construct slinker cannot represent keeps blocking.

Done when:
- each system has fixtures comparing original and generated packages for construction, dispatch,
  inheritance, and printing, with the Linked dependency absent, installed, and already loaded;
- a declaration that leaves out a class the static calls can prove is rejected, and a malformed one
  blocks;
- `cran_packages.rs` runs voucher's own tests with fs Linked and cli External, and they pass. The
  existing case with both Linked keeps asserting its block until cli is supported.

---

## Track H: Static analysis performance

- Measure worker startup, IPC, parsing, filesystem fingerprinting, SQLite serialization, and semantic graph work separately. Keep function-level retention and an independent correctness oracle fixed.
- Measure worker reuse and lane startup before adding workers; small packages may need only one inspection lane.
- Evaluate a single owner of semantic mutation with immutable parallel observations. Replace semantic-thread claims/waits/locks only after program/blocker/provenance equivalence and sequential measurements justify it.
- Remove dead interpreter/query counters. Use real semantic work counts, and compare actual cold/warm/edit results outside timed regions; counts alone are not a correctness oracle.
- Keep SQLite; use structured artifact keys/headers and SQL grouping/filtering to delete the old filename grammar and index-header decoding. Do not introduce an ORM or semantic incrementality for this storage cleanup.
- Measure retained text across repeated library sessions. Replace the process-global strong interner with ordinary `Arc<str>` or session-owned deduplication, preserving typed names and measuring the tradeoff.

Done when:
- cold, warm, and one-file-edit measurements use the same semantic workload;
- the soundness and installation-independence corpus passes unchanged;
- any coordination replacement removes its superseded scheduler/locking mechanism, and reports measured tradeoffs without restoring query/allocation interpretation.
- after sessions and their returned objects are dropped, no process-global interner retains their unique text; repeated-session measurements report both retained memory and runtime cost.

---

## Track I: Air/Oak semantic ownership

Air/Oak changes are natural-language handoffs only; do not make commits in those projects. A coordinated pin update is allowed when validated upstream APIs replace local mechanisms.

- Make Oak the sole owner of generic binding and control-flow facts: for-sequence evaluation order, later formals in defaults, lazy recursive closure bindings, returning-path binding guarantees, and captured superassignment targets. Preserve the existing R oracles; replace local proofs only when the dependency supplies their contract.
- Use a complete upstream callable-syntax view for ordinary calls, operators, extraction/subsetting, replacement calls, and language control forms. Delete the competing local call discovery and node census when that API covers the same occurrences and shadowing rules.
- Put decoded literal/name values and full R argument matching in Air/Oak. Raw strings, escaped names, missing arguments, partial matching, dots, and explicit invalid/unknown outcomes belong to those APIs. The current convenience helpers are not equivalent replacements.
- Delegate generic assignment alias provenance and required-true branch facts to Oak. Keep namespace retention, package availability/activation, declarations, resource policy, and supported-profile decisions in slinker.
- Keep the package-image/import snapshot as slinker's input to Oak; remove duplicated generic scope and resolution structures where upstream handles already preserve the required identity.

Done when:
- slinker consumes generic language facts instead of maintaining a second binding/control/call analysis;
- each deleted mechanism has an identified upstream owner and an independent behavior oracle;
- the thin adapter retains no duplicate syntax tree or generic flow engine;
- source and tarball behavior, blockers, and dependency installation independence remain covered, with every intended analysis-output change explained;
- report net production deletions separately from code movement, tests, and upstream additions. Do not claim a thousands-line reduction before it is measured.

---

## Deferred

- General External caller-effect analysis. Direct External caller-frame access is blocked; this does not establish general effects through indirect calls or native code. A blanket declaration requirement for External calls is not authorized by the recorded caller-reflection finding.
- Broader S3 precision: pruning installed registrations, exact `NextMethod` vectors, and inferred constructor classes. Require complete caller knowledge and independent dispatch oracles first.
- Resource/call coverage: explicit `system.file` `lib.loc` and computed arguments/paths, Linked `.onLoad` `libname` lowering, and dynamic-key private-environment operations. Do not widen the profile to repair an existing soundness failure.
- A richer realistic CRAN-like fixture and additional introspection/evaluation coverage. Preserve the existing corpus and fail-closed boundaries; any future construction profile must establish lexical sharing, laziness, and identity independently.
- Optional explanation-schema reduction to deterministic nodes, typed edges, diagnostics, and requested paths. It deliberately removes consumed presentation outputs; preserve the evidence used by `why`/`path` and keep this independent of semantic migrations.
- Query-level analysis incrementality, only after measurements justify it and explicit input dependencies and invalidation are established. Reuse must preserve the program, provenance, and blockers. Do not restore runtime construction interpretation or allocation summaries.
- Extending default-argument specialization to S3 methods, lifecycle hooks, native callbacks, condition handlers, `on.exit`, and finalizers. Revisit only for demonstrated coverage needs that justify the added caller tracking.
- Broad ecosystem milestones: rlang, cli, glue, vctrs, R6, httr, foreach/codetools/iterators, globals, futile.logger, and gsubfn. Keep existing regressions; new package targets do not authorize new semantic machinery by themselves.
- Slink testthat with all its dependencies Linked. This needs separate decisions about R6 and child R processes in callr/processx; it is not an acceptance gate for the current static profile.
- Bounded residual runtime over proved finite candidate sets.
- Namespace unload/reload and Linked `.onUnload`.
- Stronger External verification (exact fingerprints, ABI checks).
- An R client for `ExplanationDag`; incremental linking.
- Cross-R-version portability; `Depends` attachment; `LinkingTo`.
- Preserving the Root's original source, comments, and srcrefs.

## Traps

- Root staging library first, then `--lib` paths or, without `--lib`, the default `.libPaths()`.
  Never drop the user library.
- Explicit `--external` on a Suggests package is selected optional behavior; its contract is
  promoted into generated `Imports`.
- `R CMD INSTALL` takes one `--library=<path>` option plus the package path.
- A package's top-level R code runs once, at install time. Effects outside the namespace
  (`options()`, `Sys.setenv`) are lost in the original too; effects inside it become bindings the
  Root already keeps. It is not a gap.
- R processes `export()` after `.onLoad`, which is why Linked exports and stubs are set during
  activation.
- R serializes namespace environments by spec name and never passes them to the refhook.
- Multi-line `R -e` arguments crash R on Windows; run scripts with `-f`.
- R's C runtime does not see environment variables set by Rust on Windows after startup.
- Generated code never resolves base functions through the Root namespace.
- Invocation and escape tracking must not locate packages (`known_package`, never `resolve`).
- Tests never silently skip when R or a fixture is unavailable.

## Gate

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets --all-features
cargo build --release --all-features
```

CI runs format, clippy, MSRV, docs, and R-backed tests on Linux, macOS, Windows, and R-devel for
pull requests and pushes to `main`. Benchmarks run in their own job, sequentially, on one Linux
runner.
