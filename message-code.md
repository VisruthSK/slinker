# Code inside `{}` of text: handoff

Written 2027-01-01. Replaces `glue-code-design.md`. Current numbers are in "Counts"; anything
marked "guessed" has not been tested.

## Goal

Code inside `{}` of text declared with `evaluated_as_glue_in()` gets the same analysis as code
written at that place, and PR 171's separate rules for it are deleted.

```r
f <- function(x, user) cli::cli_text("Found {length(x)} files for {user$name}")
```

Done means: one PR, green CI, out of draft; tests comparing original and generated package with
the dependency absent, installed and loaded; counts before and after for `cli::rule`,
`rlang::abort` and a few packages that use cli a lot, including how many messages with code build
or block; true docs and PR text. The orchestrator merges, not the worker.

## Decisions by the user

- "Yes, build it" to the design below, including:
  - the declaration also promises that the code runs during the call the text is given to;
  - text in a variable builds only if every definition of each local name reaches the line with
    the text;
  - code that changes the function, or would need rewriting, blocks.
- Code inside `{}` that comes from the package's user, or that slinker cannot work out, blocks.
- Values are not code. Declares are trusted with no extra checks. Correctness before coverage,
  and no heuristics.

Decided by the orchestrator: this PR lands first. The two cli causes below belong to PR 166. No
fork edit for `cli::ansi_palettes`; it blocks, and the PR lists its site. `{.code {'{'}}` must
work. Test with CI, and run only the counts locally.

## Where things are

- PR: https://github.com/VisruthSK/slinker/pull/172, draft.
- Branch `claude/glue-code-510b4a`, last pushed commit `5fa6952`, nothing uncommitted.
- Worktree: `.claude\worktrees\adversarial-dispatch-a02512`.
- `message-code-both-causes.patch`, in this folder: the throwaway experiment that makes slinker
  follow both cli causes, for counting only. It applies to `5fa6952` (checked with
  `git apply --check`). Never push it to PR 172. In a build with it, the environment variable
  `EXP` switches the causes on: `held`, `apply`, or `held+apply`. Unset means neither.
- `message-code/`, in this folder: the scripts. Copy them to an empty folder first, because they
  write next to themselves. See "Counting again".
- The old scratch folder in temp is not needed. It may still hold a git worktree named `expwt`.
  Remove it with `git worktree remove --force PATH` (`git worktree list` shows the path), or run
  `git worktree prune` if its folder is gone. Its only edits are the patch above.
- `main` has moved to `e507250` (a thiserror bump); the branch is not updated to it.

## How the second parse works

Slinker learns that a string holds code only after analysing the function around it, because it
must first see the string reach a declared parameter. So it parses the function again.

`crates/slinker-core/src/syntax/oak/glue_text.rs`
- `code_in_text` reads the string. `read_braces` and `closing_brace` find the code, following
  cli's scanner. Styles (`{.cls {x}}`), plurals (`{?s}`), `{{` and constants are not code.
- `written_code` makes two copies of the function: one with the string replaced by `!{ code }`,
  one by an empty `!{ }`. Both have the string's length, so every position stays the same.
- `split_at` keeps the facts inside the block and compares all facts around it between the two
  copies. A difference blocks: the code changes the rest of the function.
- `defines_names` blocks code that defines a name in the function.
- `names_keep_their_meaning` is the timing rule. For a string written directly in the call's
  argument, no name its code uses may be defined elsewhere inside that call. Otherwise every
  definition of each name must reach the string.
- The result is a `TextCode`: `Absent`, `Written` or `Blocked`.

`crates/slinker-core/src/syntax/facts.rs`: `ParsedExpression::split_off` takes out the facts
inside a range.

`crates/slinker-core/src/analysis/declared_code.rs`
- `settle_glue_texts` finds new texts, and `join_glue_code` sends their facts through
  `process_facts`, the same path as other code.
- `finalize_glue_texts` reports the blockers, including one for any rewrite that lies inside
  text, because text cannot be rewritten.

`relocation.rs` has `take_within`, which takes out those rewrites. `process.rs` now records
declared parameters in `process_closure`, so joined code does not record them twice.

## State

Done: the second parse, the joining, PR 171's rules deleted, first version of the tests and of
`docs/declarations.md`, the cli causes reported.

Half done: commit `5fa6952` is meant to fix the false blocks. Nobody has seen it pass or fail a
test. It compiles without errors (the MSRV job passed), but Clippy fails on one line:
`take_within(&mut self, place: Span)` in `relocation.rs:280` must take `&Span`, and its one caller
in `declared_code.rs` must pass a reference. The Test jobs were still running when work stopped;
read them on the PR. The local counts for this commit were cancelled before they started.

Not started, in order:
1. Fix the Clippy error, read the Test jobs for `5fa6952` and fix what is left. Then run the
   counts below, which also compare text with ordinary code.
2. Add behaviour tests for newly building cases: `{environmentName(topenv())}`,
   `{get("helper")(x)}`, `{do.call("helper", list(x))}`.
3. Count `rlang::abort` and the packages in the table, and count messages with code that build
   or block.
4. Recheck the docs, write the PR text, wait for green CI, mark the PR ready, report.
5. Remove the old `expwt` worktree if it is still there.

## Failing tests at bd0b1e3

848 of 854 pass on Ubuntu. All six failures are in `crates/slinker-cli/tests/suite/declared_code.rs`.

| Test | Cause | Status |
| --- | --- | --- |
| `a_local_function_defined_after_the_text_is_not_the_one_it_calls` | The comparison sees a difference for ordinary calls, `$`, `[` and `if` | Symptom proven; reason guessed, below |
| `code_in_glue_text_is_analyzed_like_code_written_there` | same | same |
| `functions_named_in_literal_glue_text_are_kept` | same | same |
| `unknown_values_in_glue_text_are_not_code` | same | Guessed; its error was not read in full |
| `code_that_blocks_where_it_is_written_blocks_in_glue_text` | The test wrongly expected `environmentName(topenv())` to block. It builds as ordinary code too | Proven by `parity.py`. Case removed in `5fa6952` |
| `glue_text_that_names_a_linked_package_blocks` | The case where `say()` evaluates the text in its own frame blocks for the frame, so the message does not name `linkdep::helper`. The other cases may fail from the false block | Guessed. Case removed in `5fa6952` |

Guessed reason for the false block: the code's value flowed out of the block into the call around
it, where the empty copy has nothing. The real argument is a string, so that flow never existed.
`length(x)` and similar cannot return an environment, which fits them building. `5fa6952` puts `!`
before the block, so its value goes nowhere, and does not loosen the comparison.

`glue_text_that_names_a_linked_package_blocks` no longer covers text that names a Linked package
and runs in another frame. `glue_text_evaluated_outside_the_frame_it_is_written_in_blocks` covers
the frame rule.

## Counts

On main at d29cc34, with the forks above, from `cargo dev blockers`:

| Target | Blockers | About `{}` code |
| --- | --- | --- |
| `cli::rule` | 93 | 3 |
| `rlang::abort` | 100 | 0 |
| `pkgbuild::build` | 400 | 3 |
| `gh::gh` | 1433 | 5 |
| `httr2::request` | 261 | 3 |
| `purrr::map` | 294 | 3 |
| `usethis::use_package` | 384 | 3 |

Only `httr2::sys_sleep`, reached through `gh::gh`, blocked on PR 171's rules about code.

With the throwaway build (the patch, or its earlier form on main), from `counts.sh`:

| Target | Commit | As it is | Both causes followed |
| --- | --- | --- | --- |
| `cli::rule` | main d29cc34 | 93 | 98 |
| `cli::rule` | a23b684 | 93 | 99 |
| `httr2::request` | main d29cc34 | 261 | 263 |
| `httr2::request` | a23b684 | 261 | 266 |

On main, `cli::rule` gives 95 with the variable followed and 96 with `lapply` followed. The rise at
a23b684 comes with the false block. There are no counts for `5fa6952` yet.

### Counting again

1. Make a new folder and copy `message-code/*` into it.
2. Put a git worktree of the branch in it as `expwt`, and apply the patch there.
3. Install the forks into `forklib` in it with `R CMD INSTALL -l`: VisruthSK/cli at `2268305`, then
   VisruthSK/rlang at `029745d`, both from their `slinker` branches. Newer commits change the counts.
4. Set the first line of `counts.sh` to the folder. Run it in the background through
   `/usr/bin/perl ~/.claude/docs/heavy.pl --wait bash counts.sh`.

It prints the counts, then one entry per case in `codes.txt`. `!!` marks a case where text and
ordinary code differ. Some should differ: assignments, `assign()`, `environment()`,
`parent.frame()`, `requireNamespace()` and `linkdep::helper(x)` block only as text.
`ci.sh` waits for the PR's checks.

## Causes in cli left to PR 166

Until slinker follows these, it never reads most messages, so this PR alone barely moves counts.
- `format_inline()` holds `cli_inline` or `cli_text` in the variable `fun` (`R/cli.R:126`).
- `cli_bullets()` passes its text through `lapply(text, glue_cmd, ...)` (`R/bullets.R:62`).

For `httr2::request`, `cli_abort()` also passes `format_inline` as a value.

Still blocked in cli once both are followed: `cache_palette_color()` names `cli::ansi_palettes` in
text (`R/ansi-palette.R:16`), and `builtin_theme()` gives `format_inline()` computed text
(`R/themes.R:255` and `258`).

## What did not work

- A plain `{ code }` block without `!`: the false blocks above.
- Running the experiment in this worktree: it mixed with the real change, hence a
  separate worktree.
- Saving a patch with plain `git diff`: an external diff tool makes it invalid. Use
  `git diff --no-ext-diff --no-color`.

Rejected in the design: parsing each `{}` piece alone, which needs a second way to resolve local
names, and teaching Oak about such strings, which runs before slinker knows which they are.

## Open questions

No design question waits for the user. Two things to check:
- A function written inside text shifts the scope numbers of later local functions in the same
  body, so that text may block falsely. Fix it or document it.
- Whether `{.fun ?{x}}` still blocks. It did at a23b684.

