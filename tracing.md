# Load-hook tracing (pull request 166): handoff

Written 2027-01-01. Replaces `tracing-handover.md` and `tracing-progress.md`. "Proven" means a test, a probe or R showed it. "Guessed" means it comes from reading code.

## Goal

Slinker links chosen dependencies into an R package. The result must behave the same, or slinker must refuse to build ("block"). Pull request 166 follows each linked package's `.onLoad` call by call, without running it, so that hooks like those of cli and rlang can be linked.

Done means: all of it in PR 166, CI green on every platform, a true description that lists the changed tests, out of draft. The orchestrator merges. A worker never merges or turns on auto-merge.

## Where things are

- PR: https://github.com/VisruthSK/slinker/pull/166, branch `load-hook-tracing`, draft.
- Last pushed commit: `8d74f25`. Nothing is uncommitted. It compiles and passes Clippy, MSRV, docs, format and the release build in CI. **Its tests, Foil and Benchmarks had not finished when this was written.** Its commit message says "not compiled"; that was true only when it was made.
- Worktree: `.claude/worktrees/eval-bquote-templates-eea223`.
- Scripts: `tracing-probe/current/` in the notes folder, next to `handoffs/`. Nothing needed is left in temp.
- CI on `8d74f25` starts by itself. Read its result first.

## Decisions by the user

- A trace always runs to its end. No call, step or time limit, no fallback, and no blocker just because the trace gave up. It must be fast.
- Do as much as possible without running code. Read text built from pieces shown in the code.
- Whole-package tracing goes in this same PR, with results in the existing cache, and removes the old analysis it replaces.
- Branches that cannot run are really deleted, with everything only they used.
- A linked hook may assume the user set no R options, but the code behind those options is kept.
- Declares are trusted without extra checks. Code inside `{}` of message text from the package's user, or that cannot be worked out, blocks.
- Hand-written lists of base R functions shrink as far as possible. Each remaining entry names the hook that needs it.
- PR 166 must be green before dead-branch deletion or whole-package tracing starts.
- Summaries of base R are approved (order item 3 below).
- **The never-returns cut is approved with "check reachable code"**: before using it, read all R and C code the failing function can reach, counting every function named there, also as a value. If any of it can make another frame return, trace the call in full. What cannot be seen is assumed not to do it, and `docs/semantics.md` says so.
- **The refinement for `try_fetch` is within that approval**, with two conditions. See "Next to build".

## How the tracer works

All in `crates/slinker-core/src/analysis/load_trace/`:

| File | Holds |
| --- | --- |
| `mod.rs` | `Tracer`, the loop over hooks, the cache of evaluated promises, texts of findings |
| `call.rs` | Calls to closures: frames, their keys, reuse and rerun |
| `dispatch.rs` | S3 dispatch, registered methods, `NextMethod` |
| `environment.rs` | Environments, variables, and `Noted`: what a run read |
| `evaluate.rs` | R syntax: branches, loops, assignment |
| `base.rs` | Base functions with their own rule, session effects, handlers, compiled routines |
| `internal.rs` | Primitives and `.Internal` |
| `stored.rs` | Package objects, imports, variable lookup |
| `value.rs` | The abstract value, joins, class sets |
| `log.rs` | Findings per run, and which of them count |
| `failure.rs` | New: which functions never return, and whether an error could be caught |
| `outside_return.rs` | New: whether reachable code can make another frame return |

Outside the folder, `native/fixed.rs` proves from machine code that a C routine only returns a fixed object, and `native/mod.rs::names_in_code` finds R names (and `return`) in a compiled library.

- Each function runs once per distinct set of inputs (`FrameKey`). After 64 (`DISTINCT_INPUTS`) further calls share one joined entry. A recursion more than 2 deep joins the running frame.
- A run is repeated only if something it read has changed since. Registering a method or setting an option reruns everything.
- A newly found package, or a class not seen before, restarts the whole trace (`Stop::Restart`).
- Values only grow through `join`, and their size is capped, so every trace ends. `join` is tested over all triples of small values.
- Effects on a path that always ends in an uncaught error do not count. `on.exit()` and `finally` code does.

**The never-returns cut** is at the top of `call_installed` in `base.rs`. A call is skipped when all three hold:
1. Nothing running could catch the error (`may_survive_a_failure`). These count as catching: `tryCatch`, `try`, `withCallingHandlers`, `withRestarts`, `on.exit`, a frame with a `return()` inside an argument, a frame whose own code can be made to return, and anything called from C or by an unknown caller. This is part of the key of frames and promises.
2. The function never returns (`never_returns`), worked out upwards from base `stop()`. Recursion cannot prove itself, and each name must still resolve to the same function.
3. Neither its reachable code nor the functions named in its arguments can make another frame return.

## Done in this round

- `5620a59`: a method finds the function that called its generic, without tracing once per caller. The R worker derives the list of base generics.
- `d650122`: main merged, with PR 171.
- `432ac2f`: code in the global environment is named as the effect it has; macOS libraries with `LC_DYLD_INFO_ONLY` are read; two tests corrected.
- `f86cc03`: the cut with the strict reachable-code check; the docs paragraph in `docs/semantics.md`; and the fix for `runif(1)`, which now names what only the search path provides.

## Half done

`8d74f25` closes a gap in the cut: a caller can hand over the thing that makes the caller return. Proven in R (`tracing-probe/current/r/gap.R`): `fail(leave, environment())`, where `leave` uses `delayedAssign` on that frame, comes back.

What is wrong with the cut now:
- It has never been tested or measured. The tests are written in `load_traces.rs`: `a_function_that_never_returns_is_not_entered_unless_something_can_catch_it` and `a_function_that_can_be_made_to_return_from_outside_is_entered`. Both local runs stopped at a compile error (one wrong import, corrected in `8d74f25`).
- In the strict form it does nothing for rlang or cli, because `abort()` reaches `try_fetch`. So expect no speedup until the refinement is in.
- No test covers a handler set up in C.
- `names_in_code` reads the library and its visible names for every loaded component. Its cost is not measured.

## Next to build, in order

**1. The refinement (approved).** If the frame that is made to return is provably the running function's own, or that of a function it is written inside, count it as a `return()` in that outer function. The outer function then never counts as "never returns", but functions that call it can.

Why it is needed, measured on installed rlang 1.3.0 with `r/reach.R`: `abort > as_function > check_dots_empty0 > check_dots_empty > action_dots > try_fetch`. `cli_abort` gets there through `abort`. Of about 1,800 functions `abort()` reaches, only base `tryCatch`, base `withRestarts` and rlang `try_fetch` have a `return()` inside an argument, and each can only leave itself. `return_from()` and `catch_cnd()` are not reached. Counting names in strings does not change this.

"Provably" means the `eval.env` is left out, or is a local variable whose only assignment in the whole function is `environment()` at that function's top level, and which is not a parameter.

Conditions from the orchestrator:
1. `try_fetch` further out on the stack. In `try_fetch(abort("x"), error = f)`, `throw()` returns from the outer `try_fetch` and so leaves `abort()`. It sets its handlers up in C. Any active frame that code written inside it can make return, and any active native call slinker cannot follow, means trace in full. Test with `try_fetch` itself and with a copy under another name.
2. "Only assignment" includes nested functions, `<<-`, `assign()`, `delayedAssign()` and any call that is handed that environment and could write to it. `environment` must be base's. `try_fetch` hands `frame` to C, so read that C code for writes to `frame`. If it cannot be read, it falls under the documented assumption.

Near misses that must still block: `eval.env` from `parent.frame()`, from a parameter, and from a variable assigned twice.

`tracing-probe/current/refine.py` is a first draft as a patch, never compiled successfully. It does not meet condition 2 yet: it does not check that `environment` is base's when a package defines its own, and it does not look at R functions that are handed the frame. Condition 1 is meant to be covered by the strict check on active frames in `may_leave_otherwise`, but is untested.

Then measure `cli::rule`, `rlang::abort` and the two timed-out tests, and send the orchestrator the time, count and deepest route.

**2. Methods as tracked reads, no restarts.** Looking up methods of a generic becomes a read like any other, so a newly found package reruns only what looked up that generic. Not started. A restart is still needed when a package brings classes the trace did not know, because values have already dropped them. Idea, not tried: start with the classes of every package the linked packages could load.

**3. Summaries of base R (approved).** For each function of the packages that come with R, work out once what it can do when every argument is plain data: its effects and the kind of value it returns.
- Use the same tracer, not a second set of rules or a list. Store it in the existing cache, keyed by the target R and the tracer's version. Results must be the same with and without the cache.
- Skip a call only if its inputs are plain data and the summary has no effects. Follow every other call as now.
- Constant calls are still worked out exactly where they are today.
- Do not freeze options, locale, time zone or files into a summary. Methods a package registers on a base generic must still be seen.
- Report cold and warm times and every blocker that appears or disappears, by site. A new blocker caused only by a less exact value needs a fix. Report how many hand-written entries remain.

**4. Green CI**: determinism, native classes, Foil, Benchmarks.

**5. Only after green:**
- Delete dead branches. Tests: the function is gone from the generated package; behaviour matches with the dependency absent, installed and loaded; the branch stays when another Root function passes the argument. Report kept functions before and after for cli and rlang.
- Functions passed as arguments; namespaces and frames that are only compared or read; `loadedNamespaces()` tested for one name.
- `s3_register()` followed to `registerS3method()` or `setHook()`; stored values used later; text from known pieces.
- Whole-package tracing.
- rlang's old and new findings by site; the run over about 55 packages; counts with and without `idempotent()`.
- Shrink the lists: `INTERNAL_GENERICS`, `OPERATORS`, `SUMMARIES`, `MATHEMATICS`, `dispatches_internally` and others, with a test over locales, options and time zones.
- Tell the Impetus worker the command form: `cargo dev load PKG::FN [--called]`.

## Failing tests

CI on `432ac2f`, the same on all four platforms:

| Test | Result | Cause |
| --- | --- | --- |
| `load_hooks::a_load_hook_may_not_call_what_only_the_search_path_provides` | fails | Proven by reading the change: `432ac2f` turned a name found nowhere into an unknown value, so the message lost the name `runif`. The test is right. Fixed in `f86cc03`, not yet confirmed by a run. |
| `native_soundness::a_load_hook_runs_methods_for_the_classes_its_c_code_declares` | times out | Proven: an object of partly known class given to `as.list()` never finishes. Same without C: `x <- structure(1, class = Sys.getenv("X")); as.list(x)`. Why it grows is not known. |
| `analysis_determinism::testthat_analysis_is_independent_of_the_thread_count_and_the_cache` | times out | Guessed: the same as rlang, which testthat loads. |
| Foil | times out at 300 s in the trace | Same guess. Keep its 20 repetitions. |
| Benchmarks | does not finish | Same guess. |

## Measurements

- `cli::rule`: 27 blockers in 2 to 4 s (probe on merged code after `d650122`, Linux, release build, `slinker-dev blockers cli::rule`). Before the merge it was 40, then 49 for a while because the cli fork had new declares the branch did not know yet.
- `rlang::abort`: never finished, so there is no count. Stopped at 50 s each time; one 300 s run hit the 4 GB memory limit after 52.5 s, with 46,000 runs and 19,405 frames (with the shared-entry experiment in it).
- Nesting depth for `rlang::abort`: 1,939 with sharing by frame, 315 with a shared entry for unclear objects, 1,752 with a standard form for harmless arguments. None finished.
- Restarts for `rlang::abort`, by package found and runs thrown away: pillar 91, rstudioapi 305, ps 807, knitr 15,823, mime 29,284.
- About 90% of CPU samples are in the trace: class visits, dispatch, comparing callees, checking reads.
- `as.list()` on a compiled result: unfinished when the C code declares class `noisy`; 1.7 s for `quiet` or no class. `length()` on an unclear object takes under 6 s, but blocks on `length.hashtab`.
- `rlang`, `cli` and `vctrs` libraries do not contain the text `return` as a whole name.
- **Nothing has been measured since the cut was written.**

## Tried and did not work

- Keying base calls by the kind of each argument after 8 inputs: `cli::rule` went from 3 s to unfinished.
- One shared entry for base methods of unclear objects, sharing calls that differ only by frame, a standard form for harmless arguments, and dropping parts an unknown value covers. Saved in `tracing-probe/dropped-sharing-experiments.patch`. It also holds one useful fix: `inspects_arguments` keyed by the code instead of its span, since spliced copies share a span.
- Stopping after a number of calls: removed by order, and it hid endless loops.
- Waiting for the local build lock: often over an hour. Use CI.

## Commands

Run from the worktree, in Git Bash. `K` is the path of `tracing-probe/current`.

- `bash $K/push.sh` instruments a second checkout and force-pushes `trace-probe`. `bash $K/push.sh refined` also applies `refine.py`. This version of the script was only syntax-checked; the one it was made from worked.
- `bash $K/wait.sh`, in the background, waits and writes `/tmp/probe.txt`. `run.sh` sets the limits: `TB` seconds per package (now 150). `packages.txt` and `hooks.txt` choose what runs.
- `inst.py` adds the instrumentation to whatever tree it runs in, and ignores flags such as `--help`. Never run it in the worktree.
- `bash $K/try.sh 'functions' 'hook'` builds a tiny pair of packages and prints blockers and time. Set `BIN` to a slinker binary, `NS` for extra `NAMESPACE` lines. `b1/run.sh` does the same for the compiled fixture; it needs `b1/lib` with `nativedep` installed.
- Local builds and tests go through the machine-wide lock: `/usr/bin/perl ~/.claude/docs/heavy.pl --wait COMMAND`.
- Before handing off: `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --all-targets --all-features`, `cargo build --release --all-features`. The full test suite was not run locally in this round.

## For the PR description

Changed tests:
- `first_use::a_package_has_no_exports_while_its_load_hook_runs`: the hook asks for the exported function directly instead of through an option.
- `load_methods::a_value_from_another_package_runs_the_method_only_with_its_class`: accepts `utils::head()`, which drops the class, and blocks on `stats::setNames()`.
- `load_traces`: 4 calls per level instead of 10 in the repeated-calls test, because installing the package really ran them.
- `load_hooks`: `runif(1)` and `str(1)` block; entries for `.libPaths`, `file.mtime`, `file.info` and `fileSnapshot` dropped; `local(hook <- 1, envir = globalenv())` expects `<-`.

## Open questions and loose ends

- Not asked yet: may `getRversion()` and `R.version` count as the target R's version?
- A write into a caller's frame is never treated as certain, so a flag set that way can still block. Not a regression.
- An error in another package's hook that the calling code catches, as with `requireNamespace()`, is treated as uncaught. From reading only; check whether that is right.
- The shortcut for base generics reports nothing for `plot`, `open`, `close` or `seek` on an object known only as base data, though their methods have effects. Needs a check.
- Small precision gaps: `c()` with a piece that is never `NULL`; narrowing after `is.null(x)`; `scan()` in cli's `is_iterm_dark`; `vers != veri` in `Sys.timezone`.
- Left behind: the remote branch `trace-probe` (instrumentation only), and one extra checkout called `ptree` in `git worktree list`. Both can go.
