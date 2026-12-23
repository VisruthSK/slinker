# Differential and property-based testing for 0.1.0

The primary evidence comes from **real packages running their own original tests**.
For a successful link, the generated package must preserve the original's observable
behavior within the [supported profile](../docs/semantics.md). Use target R and the
installed original as the oracle. A blocked build supplies no behavioral comparison.

Implement the comparison once in the library. Expose it through `slinker verify`
and use the same comparison in CI and the CRAN farm. Passing tests cannot override
a blocker.

## Decided on 2026-12-23

- `slinker verify PKG` builds the package, runs its tests in all three states and prints a
  short summary. A difference fails the command. `--json` prints the full report. The full
  report is also saved in slinker's cache and its path is printed. The author leans towards
  `--no-file` to turn saving off; confirm the name before adding it.
- The comparison is exact: the same tests, order, kinds and messages. Ignore only memory
  addresses, temporary paths and elapsed times.
- A test that uses the removed dependency directly is named in the report and left out of
  the comparison. The rest of the suite still counts. Establish this from the test source,
  not from an error message.
- Generate cases with `proptest` from a typed program model, in tests only. Limit the
  number of shrinking steps, because each one installs packages and starts R.
- Reducing a failing upstream test stays a development command until the comparison settles.
- The mandatory packages and a small fixed seed run in the existing test job on every
  platform. A larger run with a new logged seed is scheduled.

## Original suites in CI

Start with the [CRAN harness](../crates/slinker-cli/tests/cran_packages.rs).
It provisions packages, runs selected original checks and asserts expected blockers.
Keep those cases. Add positive cases that exercise actual dependency removal.
Choose a small reproducible set with meaningful upstream tests. Record any source
changes or declarations separately from results for unmodified upstream releases.

1. Freeze the source, original tests including helpers and data, dependency versions,
   target R, selections and test configuration. Install the original and run its
   suite in a fresh process. Establish a passing baseline before judging slinker.
2. Slink that same source once. Record the generated artifact digest and confirm
   which dependencies were actually Linked. Install independently of the original.
3. Run the frozen upstream suite against the installed generated Root. Verify its
   loaded namespace path inside the test process. Prevent source-tree loading,
   the original Root and ambient libraries from substituting for the artifact.
4. Repeat in fresh processes using the same artifact in each state below. Check
   library visibility and loaded namespaces before loading the Root. Account for
   packages that the test runner itself loads.

| Linked dependency state | Comparison |
| --- | --- |
| Absent from all visible libraries | Original with normal dependencies, initially unloaded |
| Installed and initially unloaded | Original with the same initial library and load order |
| Already loaded | Original with the same dependencies preloaded before the Root |

Preserve the upstream test entry point, setup, teardown and expectations. Check
that tests actually ran. Compare test identity, multiplicity, expectation counts,
failures, errors, skips and warnings where available. For script suites, capture
the original assertions and observable output. Test counts alone can hide one
missing test behind a different one. Preserve raw results for diagnosis.

Report baseline failures, missing prerequisites, unstable observations, blockers,
installation failures and behavioral differences separately. A mandatory case that
cannot run fails CI explicitly. If a suite needs the removed dependency for its own
setup, report that constraint. Do not restore the dependency to claim an absent-state
pass. Never edit an upstream expectation to accept generated behavior.

## Generate cases beyond upstream coverage

Generate small valid Root and dependency packages, inputs and call sequences from
a reproducible seed. Exercise lexical shadowing, lazy arguments and defaults,
closure capture, shared mutable state, imports and re-exports, S3 dispatch,
initialization order and computed calls. Combine features so interactions are tested.
Keep declarations true and distinguish invalid inputs from valid unsupported programs.

For each accepted build, compare returned values, types, attributes, visible output,
conditions and observable state changes. Probe sharing by mutating through one
reference and reading through another. Repeat calls to expose duplicated effects.
Record generated, baseline-valid, blocked, successfully compared and divergent
case counts so a run that blocks everything cannot pass as coverage.

## Automatically minimize a discrepancy

Save the original failing case before reducing it. Record the seed, source and
dependency identities, slinker revision, commands, environment, installation state,
test identity and both observations. Confirm the difference repeats in isolation.

- For upstream failures, isolate the failing test or shortest necessary ordered
  group, retaining required fixtures and setup. Preserve the full suite as the
  acceptance check. Work on disposable copies during reduction.
- For generated cases, shrink inputs, call sequences, expressions, bindings,
  imports and package structure. Try the same reductions on an isolated upstream
  reproducer where practical.
- Reinstall and rerun both sides for each candidate. Require a valid baseline,
  successful link and the same distinguishing observation in the same state.
  Reject candidates that merely block, lose the test, fail setup or produce an
  unrelated error. Keep the smallest confirmed reproducer found and report any
  limits on reduction.
- Emit a standalone regression fixture and replay command. Derive its expectation
  from the original. Verify that it exposes the defect before the fix and passes
  afterward. Rerun the complete original suite after the repair.

## Acceptance

- CI demonstrates real dependency removal with passing original suites in all
  three generated states. A deliberate wrong-library run, missing test and new
  skip are each detected by the comparison.
- A seeded property run can be replayed independently. Its report distinguishes
  successful comparisons from rejected or unexecuted cases.
- Demonstrate automatic reduction on a known discrepancy or controlled faulty
  artifact. Replay the reduced case in a clean environment and verify it detects
  the same difference. Preserve the unreduced evidence.
- The [coverage farm](cran-slink-coverage-farm.md) can use these comparisons
  without requiring a public website or a full CRAN sweep for 0.1.0.

The mandatory package set is still open. The author wants small real packages with many
reverse dependencies. Try foreach, doParallel, doSNOW, here and formula.tools first.
