# Linking cli

A package that imports one cli function has 86 blockers on the `sound-reflection` branch
(pull request 101). The count is the same for `ansi_strip()`, `col_red()`, `rule()` and
`cli_text()`, because all of them come from loading cli. Reproduce it with
`cargo dev blockers cli::ansi_strip`.

## The load hook

Most of the blockers are effects slinker thinks cli's `.onLoad` runs. A load hook's reach is
every function slinker cannot rule out running at load. For cli that is 600 graph nodes and
62 effects. Each row below ignores some
graph edges and counts again, using `cargo dev load`:

| Ignored | Effects left |
| --- | --- |
| Nothing | 62 |
| Members of `err` | 56 |
| The callr handler in `options()` | 62 |
| Functions behind registered S3 methods | 46 |
| All three | 2 |

These are simulated counts. They show what a fix could clear, not that ignoring the edges
is sound. All three are needed: leaving any one out leaves 40 to 56 effects.

List members, the callr handler, active bindings and S3 methods are built. A called list
member is the only one counted at load, and fixed option names are followed through
parameters. Using an active binding counts only its own function. `docs/semantics.md`
describes the S3 rule.

With no summary for its C code, cli still has 54 effects over 523 nodes, because every method
counts. The next step is that summary. Each summarized routine has to declare
`returned_classes`.

`cargo dev load cli::ansi_strip` lists what makes every method count. Most of the entries are
in functions that the methods themselves reach, so they should go once the ones the hook
reaches directly are gone.

**Decided on 2026-12-22:**

- The base functions known to create no class are a list checked by hand.
  `base_functions_create_only_the_classes_slinker_lists` fails when R changes one of them.
- An option value passed to a base function such as `tolower()` counts only the methods of the
  generics that function can call. Any other use makes every method count.

cli stores `.Call <- NULL` in its namespace. R skips it when it looks up a function to call,
but slinker resolves `.Call()` to it. Until that is fixed, the list of causes for cli leaves
out its C calls.

The two effects left are `options()` in `.onLoad` and `cat()` in `ansi_show_cursor()`.

`cargo dev load cli::ansi_strip --nodes` lists the reach, and `--why cli::NAME` shows a path.

## The other blockers

- `Sys.time()` and the timer thread in the load hook.
- C code without a `SLINKER_NATIVE_SUMMARIES` entry.
- S4 class definitions for `cli_boxx`, `cli_rule` and `cli_tree`.
- `do.call()` and `exists()` with computed names.
- cli's own namespace used as a value.
