# Inference findings

Results of the [inference audit](inference-audit.md) at `36f1abc` with R 4.6.2 on
Windows. No production code changed.

## Successful builds that change behavior

Each case built without a diagnostic, installed without the Linked package and gave a
different result from the original. `hidden` is an unexported function returning 42.

| Linked code | Original | Slinked |
|---|---|---|
| `delayedAssign("lazy", Sys.getenv("X"))` at top level | value when first used | value at build time, no error |
| `do.call("identity", list(call("hidden")))` | 42 | error: `hidden` was removed |
| `do.call("eval", list(call("hidden")))`, `ev <- eval; ev(...)`, `match.fun("eval")(...)` | 42 | same error |
| `lapply(1, "hidden")` | 42 | same error |
| `sapply`, `vapply`, `mapply` or `Reduce` with the name in a variable | 42 | same error |
| `lapply("hidden", match.fun)`, computed `mget()`, `as.function()`, `body<-` | 42 | same error |

A `tryCatch()` turns the removed-binding error into a silent wrong answer, which was
also reproduced.

- **Delayed bindings.** `ObjectScanner::scan_binding` forces every demanded promise. It
  does not separate R's lazy-loading promise from one the author wrote.
- **Code in arguments.** `reflective_lookup` checks which function `do.call` runs and
  never looks at `args`. A declared or local `what` has the same hole.
- **Names passed as functions.** `reflective_name_formals` covers `get`, `get0`,
  `exists`, `match.fun` and `do.call`. The apply family also calls `match.fun`, but
  nothing checks its function argument.
- **Indirect `eval`.** Only a direct call to `eval` blocks.

## What stops major packages

62 installed packages were analyzed as Roots. None was free of blockers.

- 19 ended in a worker error instead of a diagnostic. In 18 the cause was vctrs, which
  defines `as.data.table` with `delayedAssign()`. The worker forces it without the
  namespace's imports and fails. The 18 include dplyr, tidyr, purrr, stringr, readr and
  ggplot2. lubridate fails while forcing an S4 object.
- With vctrs External, dplyr, ggplot2, stringr and purrr are analyzed. cli contributes
  about 190 diagnostics to each and rlang about 125. In stringr, 138 of cli's 189 are
  load hooks reading shared state such as options and environment variables.

Most widespread blockers among the 43 that finished:

| Blocker | Roots | Distinct sites |
|---|---:|---:|
| Computed `do.call()` | 34 | 201 |
| Direct `eval()` | 32 | 268 |
| Namespace value escapes | 32 | 243 |
| Unaudited native code | 30 | 38 |
| Optional package availability | 27 | 76 |
| Computed `exists()` / `get()` | 26 / 25 | 77 / 151 |

Clearing one blocker does not make a package build. here also has three `eval()` sites
in rprojroot, and whisker has two unrelated blockers.

## Where precision is lost

| Code | Result | Missing proof | Owner |
|---|---|---|---|
| `do.call(paste, x)`, `do.call(helper, x)` | blocks | none, slinker already resolves the name | `reflective_lookup` |
| `do.call(stats::median, x)` | blocks | none | `reflective_lookup` |
| `do.call(function(...) ..., x)` | blocks | none, `call_arguments` accepts only names | Oak integration |
| `g <- paste; do.call(g, x)` | blocks | none, `only_closures` drops the known origin | Oak integration |
| `g <- if (p) f1 else f2` | blocks | value of an `if` expression | Oak `ValueOrigins` |
| local override that may fall back to a namespace function | blocks | partial origins combined with the namespace binding | both |
| `what` is a parameter | blocks | every caller | leave blocked |
| `paste <- "sum"; do.call(paste, x)` | blocks | string origin | leave blocked |

In installed code from 109 major packages, 427 of 754 `do.call` sites name an installed
function, either bare or with `pkg::`. Only 15 pass a parameter. Of the blocked owners
that could be matched to source, resolving names answers which function is called for
109 of 147.

For the apply family, 3,424 of 3,891 sites (88%) pass an installed function, a function
literal or a string.

`is_local_closure` should become the set of functions a value can be, plus whether the
set is complete. One consumer can then replace the separate `do.call` handling in
`reflective_lookup`, `do_call_invocation` and `process_declared_callable_calls`.

## Calls through helpers

`CallerCoverage` was sound in every case tried: a known call, a wrapper, recursion,
returning the generic, passing it to a callback, `do.call("gen", ...)` and
`lapply(x, "gen")`. It dropped an unused method only for a direct call with a declared
class. `class_domain_for` reads declarations only, so classes are never inferred.

Promise timing matters. A caller that rebinds a variable before the argument is forced
changes the value received, so an argument's origin at the call is not its value in the
callee. Any interprocedural step must handle that.

Major packages rarely pass a parameter to `do.call` or the apply family, so nothing here
justifies interprocedural analysis yet.

## Proposed order

1. **Stop forcing the author's delayed bindings.** Keep the expression, analyze it and
   emit it as a delayed binding. This fixes the silent bug and the vctrs failure. Until
   then, block with a diagnostic.
2. **Close the reflection holes.** Apply one rule to `do.call`, the apply family and
   indirect `eval`. This needs the first decision below.
3. **Resolve functions passed by name.** Small, and the largest gain for `do.call`.
4. **Teach Oak the value of `if` and `{}` expressions.** For
   `g <- if (p) mean else median`, a consumer asks which expressions `g` can hold. An
   `if` without `else` also yields `NULL`. Test one complete and one incomplete case.
   Low priority, since few sites need it.

## Decisions for the author

**What happens when slinker cannot prove a `do.call` argument list is plain data?**

- Block. Sound and simple, but it rejects most idiomatic uses, including
  `do.call("rbind", x)`, which is accepted today.
- Track where code is built. 64 of the 74 packages that use `do.call` also build code
  from values somewhere, so a whole-program check would nearly always fail.
- Keep every binding and import of the Linked namespace the call runs in. Recommended.
  Nothing it can look up by bare name is missing, at the cost of tree shaking there.
  Code built as `pkg::name` still needs its own proof or a blocker.

**Do load hooks that read shared state stay blocked?** They are most of cli's
diagnostics, and most of the tidyverse depends on cli. This is a separate design.

## Next experiment

In a throwaway branch, keep whole namespaces for unproven `do.call` lists and rerun the
43 packages. Count kept bindings and new blockers. If the extra code mostly brings new
blockers, reject the recommendation and block instead. Declarations remain useful for
parameters and other values only the author knows.

## Not checked

- Whether cached parses record every name these new proofs would depend on.
- Default-argument specialization for `system.file()`.
- Installed and already-loaded states. Differences above were found with the package absent.
- rslurm as a whisker Root. whisker was analyzed as its own Root.
- The source survey matches syntax, so its counts are approximate.
