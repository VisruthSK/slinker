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

## What stops cli

A package that imports one cli function has 86 blockers. The count is the same for
`ansi_strip()`, `col_red()`, `rule()` and `cli_text()`, because all of them come from
loading cli. About 53 are effects slinker thinks cli's load hook runs.

A load hook's reach is every function slinker cannot rule out running at load. For cli it
covers 600 graph nodes and 62 effects. Each row ignores one kind of edge and counts again:

| Ignored | Effects left |
| --- | --- |
| Nothing | 62 |
| Members of `err` other than the one called | 56 |
| The callr handler in `options()` | 62 |
| Functions behind registered S3 methods | 46 |
| All three | 2 |

Fix all three before judging any of them. Leaving out one of them leaves 40 to 56 effects.

1. **List members.** `.onLoad` calls `err$onload_hook()`. `err` is a list of functions, and
   reading it counts every member as run. The syntax side can already name the field in
   `err$x`. The worker does not record element names. `err` has a class, so a `$` method
   for that class would have to be ruled out. Any other use of `err` must still count every
   member.
2. **The callr handler.** `--private-option` drops the handler only if no Linked code may
   read the option. `code_theme_opt()` calls `getOption(option)` with a parameter, which
   may name any option. Its callers pass fixed strings.
3. **S3 methods.** Activating a namespace counts its registered methods as run. Calls to
   `UseMethod()` and dispatching primitives already add their own edges. Base closures do
   not: `sapply()` can call an `as.list` method. The registration edges are the only
   protection against that, so they cannot simply be removed. This needs a design.

`symbol` and the progress-bar bindings count only because item 1 reads `symbol`.

The other blockers are separate: `Sys.time()` and the timer thread in the hook, C code
without a `SLINKER_NATIVE_SUMMARIES` entry, S4 class definitions for `cli_boxx`, `cli_rule`
and `cli_tree`, `do.call()` and `exists()` with computed names, and uses of cli's own
namespace as a value.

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
