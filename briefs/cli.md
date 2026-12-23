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

cli still has 70 effects over 523 nodes, because every method counts. Before slinker saw the
base calls behind cli's `NULL` values, and before it watched more functions, that was 54. In
that earlier measurement, a trial summary of its C code changed nothing by itself. Neither
did adding `--private-option cli::callr.condition_handler_cli_message`, which left 53.

The callr handler reaches most of the package, and that code reads options under computed
names, so the handler has to stay. Leaving out the handler and the methods by hand gives 2
effects over 66 nodes. In those 66 nodes, these still make every method count, even with the
trial summary:

- `options()` and `environment()` in `.onLoad`;
- `sink.number()`, `cat()`, `.packages()`, `search()`, `commandArgs()`, `package_version()`,
  `getNamespaceVersion()` and `asNamespace()`, which are not on the checked list or not in a
  form it accepts;
- `ps_ppid()` from the ps package, and the option value `is_dynamic_tty()` keeps in `x`.

Each needs a rule before a C code summary can lower the count.

**Decided on 2026-12-22:**

- The base functions known to create no class are a list checked by hand.
  `base_functions_create_only_the_classes_slinker_lists` fails when R changes one of them.
- An option value passed to a base function such as `tolower()` counts only the methods of the
  generics that function can call. Any other use makes every method count.

cli stores `NULL` under `.Call`, `Sys.time`, `system` and seven other base names. R skips
those when it looks up a function to call, and slinker does too, so their calls count as load
effects. Each name also blocks once, because cli's dependencies create names slinker cannot
read, and one of those could be a function stored under it.

The two effects left are `options()` in `.onLoad` and `cat()` in `ansi_show_cursor()`.

`cargo dev load cli::ansi_strip --nodes` lists the reach, and `--why cli::NAME` shows a path.

## The other blockers

- `Sys.time()` and the timer thread in the load hook.
- C code that uses `R_GetCCallable` and `GetProcAddress`, and has no
  `SLINKER_NATIVE_SUMMARIES` entry.
- S4 class definitions for `cli_boxx`, `cli_rule` and `cli_tree`.
- `do.call()` and `exists()` with computed names.
- cli's own namespace used as a value.
