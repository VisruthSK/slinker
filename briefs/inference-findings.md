# Inference findings

Results of the [inference audit](inference-audit.md) at `36f1abc` with R 4.6.2 on
Windows, updated after the first fixes. Delayed bindings now stay delayed, functions passed
by name are resolved, and names slinker cannot see block. What remains open is below.

## Open: code in `do.call` argument lists

Each case builds, then fails without the Linked package. `hidden` is an unexported function
returning 42.

| Linked code | Original | Slinked |
|---|---|---|
| `do.call(identity, list(quote(hidden())))` | 42 | error: `hidden` was removed |
| `do.call(identity, list(call("hidden")))` | 42 | same error |
| `do.call(identity, list(as.call(list(as.name("hidden")))))` | 42 | same error |
| the same with a computed name, or code passed in by a caller | 42 | same error |

A `tryCatch()` turns the removed-binding error into a silent wrong answer, which was
also reproduced.

`reflective_lookup` checks which function `do.call` runs and never looks at `args`.

## What stops major packages

62 installed packages were analyzed as Roots. All 62 now finish, up from 43 before the
vctrs and lubridate crashes were fixed. None is free of blockers.

Functions with a blocked `do.call()` fell from 288 to 62. rebus.numbers, one of the CRAN
packages in the test suite, now builds with rebus.base Linked.

Clearing one blocker does not make a package build. here also has three `eval()` sites
in rprojroot, and whisker has two unrelated blockers.

## Calls through helpers

Wrappers such as `each <- function(x, f) lapply(x, f)` are common in cli, vctrs and pillar.
They are accepted when every caller is known to pass a function.

`CallerCoverage` was sound in every case tried: a known call, a wrapper, recursion,
returning the generic, passing it to a callback, `do.call("gen", ...)` and
`lapply(x, "gen")`. Classes are read from declarations only and never inferred.

Promise timing matters. A caller that rebinds a variable before the argument is forced
changes the value received, so an argument's origin at the call is not its value in the
callee. Any interprocedural step must handle that.

## Decisions for the author

**What happens to code in a `do.call` argument list?** R evaluates it in the Linked
namespace, where it may name a dropped function.

- Block whenever the list is not provably plain data. Sound, but it rejects
  `do.call("rbind", x)` and most other uses.
- Keep the functions named by code written in the package: `quote()`, `call("name")` and
  `as.name("name")`. Names built from other values still reach the removed-function error.
  Recommended. It fixes the first three rows and keeps tree shaking.
- The second option, and also block a list that visibly contains code built from computed
  names. Lists received from callers are still accepted.

**Which load hook effects are allowed?** Slinker blocks a Linked `.onLoad` if anything it
can reach reads an option or environment variable, prints or warns. That includes
functions the hook only stores for later, such as the active binding behind `cli::symbol`.

## Not checked

- Whether cached parses record every name these new proofs would depend on.
- Default-argument specialization for `system.file()`.
- Installed and already-loaded states. Differences above were found with the package absent.
- rslurm as a whisker Root. whisker was analyzed as its own Root.
- The source survey matches syntax, so its counts are approximate.
