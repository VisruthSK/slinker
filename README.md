# Where slinker stands, 2027-01-01

`tracing.md` covers pull request 166 and `message-code.md` covers 172.

## Open pull requests, both drafts

| | 166, load tracing | 172, code in message text |
| --- | --- | --- |
| Branch | `load-hook-tracing` | `claude/glue-code-510b4a` |
| Worktree in `.claude/worktrees/` | `eval-bquote-templates-eea223` | `adversarial-dispatch-a02512` |
| Last CI result | 432ac2f: 877 of 880 on Ubuntu | bd0b1e3: 848 of 854 on Ubuntu |

**166.** One test fails on a message about `runif(1)`. Two tests time out at 300 s, and Foil and Benchmarks don't finish. The order given to the worker:
1. Skip the inside of a function that always fails when nothing catches the error, after checking that no R or C code it can reach makes another frame return.
2. Redo only what read a generic's methods when a new package turns up, instead of starting over.
3. Work out once per R version what each base R function does with plain data, and save it in the existing cache.
4. All checks green.
5. Really delete branches that can't run, with what only they used.
6. Trace the whole package, including the two cli patterns under "Found in cli".

Left for the driver on 166: add the approved line to `AGENTS.md` on that branch, review, merge, recount cli and rlang. The line:

> One exception: when slinker traces what a load hook does, it may assume the user has not set R options. The code behind those options is still kept.

**172.** Code in `{}` is analyzed by parsing the function again with that code in place of the string. All six failures are in `declared_code`. At least three are ordinary calls refused by the check that compares the two parses; the cause is not known.

## Why rlang is slow

Read from probe run 53200073095 and rlang's source. At 38,000 calls the trace was inside `.onLoad > run_on_load > s3_register > warn > validate_signal_args > abort`, and from there in cli's theme setup, `sessionInfo()` and base R's help renderer. It had started over five times. That step 1 fixes this is expected, not measured.

## Blocker counts

| | Count | Code |
| --- | --- | --- |
| `cli::rule` | 27, in 3 s | 166 with 171 merged in |
| `cli::rule` | 93 | main, measured by the message-code worker |
| `rlang::abort` | does not finish in 50 s | 166 |
| `rlang::abort` | 100 | main |
| `httr2::request` | 261 | main |
| `purrr::map` | 294 | main |
| `usethis::use_package` | 384 | main |
| `pkgbuild::build` | 400 | main |
| `gh::gh` | 1433 | main |

## Found in cli

- `format_inline()` puts `cli_inline` or `cli_text` in a variable and calls that, so slinker treats their callers as unknown. `cli_bullets()` calls `lapply(text, glue_cmd)`, where slinker loses that the text came from `text`. 166's whole-package tracing should cover both.
- On main, following both clears 3 blockers and uncovers 8 (93 to 98). Five of the 8 come from 171's rules, which 172 replaces.
- `cache_palette_color()` names `cli::ansi_palettes` inside text. That blocks, and the forks only get declares.

## Forks, both on branch `slinker`

- VisruthSK/cli at 2268305: `.onLoad = idempotent()` and eight more declares.
- VisruthSK/rlang at 029745d: no longer finds rlang by name in C. CI is green on 9 platforms. The fork is detached from r-lib.

## Merged on 1 January

157 and 171. 173 (a dependency update) merged too, so both branches are behind main.

## Not asked yet

May `getRversion()` and `R.version` in a traced hook count as the version of the R slinker builds with? Dropping branches for other versions means the package only works on that version. First check what a generated package does on another R version today.


## Approved, not started

- Refusal tests that share a build, only where one case can't hide another.
- Learning from checks in code, such as `check_string(x)`.
- After 0.1.0: private copies report their original package name in errors.

vctrs finds rlang by name in C as the old rlang did, and has no fork.


## Settled for the error shortcut in 166

A `return()` that provably leaves only the function it is written in, as in rlang's `try_fetch()`, does not switch the shortcut off for callers. Two conditions: a `try_fetch()` already running further out counts as catching the error, and nothing else may write to the variable that holds the frame.
