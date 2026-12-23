# Inference findings

Results of the [inference audit](inference-audit.md) at `36f1abc` with R 4.6.2 on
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

A package that imports one cli function is blocked 86 times. The count is the same for
`ansi_strip()`, `col_red()`, `rule()` and `cli_text()`, so the blockers come from cli's
load hook and not from the function used. The hook:

- sets `callr.condition_handler_cli_message` to `cli__default_handler` when that option is
  empty. The handler reaches cli's message engine, including its `eval()` calls and output;
- starts a timer thread in C and registers finalizers and a task callback;
- records the load time with `Sys.time()`;
- creates `symbol` and 22 progress-bar bindings. These no longer count as load effects by
  themselves.

cli's C code also needs a `SLINKER_NATIVE_SUMMARIES` entry, and `cli_boxx`, `cli_rule` and
`cli_tree` have S4 class definitions slinker cannot read.

**Open decision: may a Linked hook set an option?** If the real cli loaded first, the option
already holds its handler and the Linked copy leaves it alone. If the Linked copy loads
first, the real cli leaves the Linked handler in place. The result depends on load order,
so this needs a rule that holds with cli absent, installed and already loaded.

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
