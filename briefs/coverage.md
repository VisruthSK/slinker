# Broader R support

Choose work from observed blockers. Compare accepted cases with the installed
original and retain a nearby case that must still block. Bring changes to the
[construction model](model.md) to the author first.

## Calls and environments

- Investigate indirect External access to caller frames and native effects.
  The direct access blocker alone gives no basis for requiring declarations
  on all External calls.
- Require complete caller evidence and independent dispatch tests before pruning
  installed S3 registrations, following exact `NextMethod` vectors or inferring
  constructor classes.
- Measure the need for default specialization in S3 methods, hooks, native
  callbacks, condition handlers, `on.exit` and finalizers.
- Explore computed private-environment keys and runtime selection from proven
  finite sets. Test reflection, evaluation, lexical sharing, laziness and identity.

## Resources and package lifecycle

Investigate explicit `system.file` library paths, computed selectors and observable
Linked `.onLoad` uses of `libname`. Treat unload, reload and Linked `.onUnload`
as separate lifecycle decisions. Other open questions include External fingerprint
and ABI checks, cross-R-version portability, `Depends` attachment, `LinkingTo`
and preservation of Root source, comments and source references.

## Real packages

Restore generated-package comparisons for rebus.numbers, represtools, rslurm
and here once the computed callables and any remaining blockers are resolved.
Keep the lookup, native and optional dependency regressions for pkgcond, doubt,
config and qrcode.

Candidate packages include rlang, cli, glue, vctrs, R6, httr, foreach, codetools,
iterators, globals, futile.logger and gsubfn. Linking all of testthat requires
decisions about R6 and child R processes started by callr and processx.

## Incremental linking

Compare fresh builds, warm rebuilds and one-file edits. Separate Root capture
and installation from analysis, preflight and publication. Keep fresh staging
until reuse accounts for changed installation dependencies. For query caching,
identify all inputs and invalidation rules first. Compare the program, provenance,
diagnostics and failure behavior with fresh builds. Keep measured low-cost
improvements independent of a larger incremental design.
