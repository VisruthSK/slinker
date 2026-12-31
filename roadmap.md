# slinker roadmap

## 0.1.0

An R package author can remove dependencies in CI and ship an ordinary source
package. Users install it with R and the remaining External dependencies.
The first release can support a narrow subset of R. It has no CRAN coverage quota.

### Next up

1. Clear the blockers in the [inference findings](briefs/inference-findings.md) that stop
   major packages, starting with cli.
2. [Challenge successful builds](briefs/adversarial-review.md). Reproduce silent
   changes in behavior. Fix them or block the affected programs before expanding coverage.
3. [Build verification](briefs/differential-testing.md) in the library and expose it
   through `slinker verify`. Start with real packages' original test suites.
4. [Run a small CRAN census](briefs/cran-slink-coverage-farm.md#first-reproducible-run).
   Use recurring blockers to choose the next inference improvements.

### Ready to ship when

- [Tree shaking](briefs/release-example.md#tree-shaking) removes unused Linked implementations while
  preserving the whole Root. Multiple real packages drop dependencies and pass their
  unchanged suites with those dependencies absent, installed and already loaded.
- [Property tests](briefs/differential-testing.md#generate-cases-beyond-upstream-coverage)
  reproduce failures from a seed and automatically shrink them into regression fixtures.
  No known divergence within the [supported profile](docs/semantics.md) remains open.
- A Linked load hook does not repeat R's own warnings, or the errors that `try()` prints, when the
  real dependency is already loaded.
- An author can [reproduce the example](briefs/release-example.md) from a release
  binary, explain a retained dependency, resolve a blocker and verify the result in CI.

## After 0.1.0

- [Link cli](briefs/cli.md). Three causes in its load hook have to be fixed together.
- Link checkmate.
- [Object systems and dispatch](briefs/object-systems.md) covers S4, declarations
  for generics and third-party code, R6 and S7. [Voucher](briefs/voucher.md) is a test case.
- [Broader R support](briefs/coverage.md) includes dynamic calls, lifecycle, resources
  and packages that start child R processes.
- [Leave out code for other platforms](briefs/platform-erasure.md). A Windows build does not need
  the code and dependencies that only Unix uses.
- [Keep the original text of rewritten calls](briefs/rewritten-calls.md) in errors and
  function bodies.
- [Link scripts](briefs/scripts.md). Turn one R script into a slinked script and a package
  holding its dependencies.
- [Scale the CRAN farm](briefs/cran-slink-coverage-farm.md#scheduling-and-reuse),
  publish the coverage dashboard and distribute verified artifacts separately.
- [Build the R explanation client](briefs/r-explanations.md) for terminal and offline
  browser use. Investigate [incremental linking](briefs/coverage.md#incremental-linking)
  if measurements justify it.
