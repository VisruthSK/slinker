# Inference findings

Results of the inference audit at `36f1abc` with R 4.6.2 on
Windows, updated after the first fixes. Delayed bindings now stay delayed, functions passed
by name are resolved, and names slinker cannot see block. What remains open is below.

## Names computed at runtime

`do.call(f, list(call(name)))` builds when `name` is computed or comes from a caller. If it
names a dropped function, the package fails with an error saying slinker removed it. A
`tryCatch()` can hide that error. Names written in the package's own code are kept.

## What stops major packages

62 installed packages were analyzed as Roots. All 62 now finish, up from 43 before the
vctrs and lubridate crashes were fixed. None is free of blockers.

Functions with a blocked `do.call()` fell from 288 to 62. rebus.numbers, one of the CRAN
packages in the test suite, now builds with rebus.base Linked.

Clearing one blocker does not make a package build. here also has three `eval()` sites
in rprojroot, and whisker has two unrelated blockers.

`cargo dev census` reported 19,739 diagnostics on 2026-12-22. ggplot2, httr2, rmarkdown, cli
and testthat have the most, at 1,336 to 1,969 each. These packages are the closest to clean:

| Package | What is left |
| --- | --- |
| curl, tzdb, yaml | A `SLINKER_NATIVE_SUMMARIES` entry for its own C code. |
| digest | The same, and two uses of its namespace as a value. |
| askpass | The same for sys, and `$` in one object, whose deparsed defaults differ. |
| here | Three `eval()` calls, and a `warning()` and a print method slinker counts in its load hook. |
| prettyunits | Three `eval()` calls. |
| generics | A check for an optional package, and one use of a namespace as a value. A package that imports only `tidy()` has neither, and builds. |
| whisker | A check for an optional package. It has none with `--external markdown`. |

All of the `eval()` calls behind here are in rprojroot, which builds functions from templates:
`eval(bquote(function(path) { ... .(x) ... }))`. With no `envir` argument, this makes an
ordinary function in the calling frame, so slinker could analyze the function as written.
The trap is `.(x)`: if `x` can hold a call or a symbol, it inserts code slinker never saw.
rprojroot does not rule this out: `has_basename(quote(f()))` returns a function that runs
`f()`, so the proof has to come from the callers.
Accept it only when every inserted value is known not to be code, and block otherwise.
prettyunits is different. It evaluates expressions stored in a list, with that list's data.

A native summary is an audit of C code and names one library image, so it covers one version
on one platform. Whether slinker should ship audited summaries, and who audits them, is an
open design question.

## What stops cli

[Linking cli](cli.md) has the measured causes.

## Calls through helpers

Wrappers such as `each <- function(x, f) lapply(x, f)` are common in cli, vctrs and pillar.
They are accepted when every caller is known to pass a function.

`CallerCoverage` was sound in every case tried: a known call, a wrapper, recursion,
returning the generic, passing it to a callback, `do.call("gen", ...)` and
`lapply(x, "gen")`. Classes are read from declarations only and never inferred.

Promise timing matters. A caller that rebinds a variable before the argument is forced
changes the value received, so an argument's origin at the call is not its value in the
callee. Any interprocedural step must handle that.

## Not checked

- Whether cached parses record every name these new proofs would depend on.
- Default-argument specialization for `system.file()`.
- Installed and already-loaded states. Differences above were found with the package absent.
- rslurm as a whisker Root. whisker was analyzed as its own Root.
- The source survey matches syntax, so its counts are approximate.
