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

List members and the callr handler are built. A called list member is the only one counted at
load, and fixed option names are followed through parameters. S3 methods are left:

Activating a namespace counts its registered methods as run. Calls to
`UseMethod()` and dispatching primitives add their own edges, but base closures do not:
`sapply()` can call an `as.list` method. The registration edges are the only protection
against that, so they cannot simply be removed.

**Decided:** count a registered method only if an object of its class could exist during
load. If slinker cannot tell which classes could exist, every method counts.

With the first two causes ignored, 73 cli functions remain in the reach. Scanning their
bodies for `structure()`, `class<-`, `attr<-` and similar calls found one class,
`cli-progress-bar`, and cli has no method for it. `cli_format()` methods for `character`,
`numeric` and `default` always count, because ordinary values dispatch to them. Keeping
those three still leaves 2 effects. The scan is a measurement, not a proof. A sound rule also has to
cover classes that come from:
- stored objects the load code reads, including the attributes of their members;
- values from outside the package, such as options, and results of External functions;
- C code, and class names that are computed.

**Decided on 2026-12-22:**

- C code must declare the classes its results can have, in a new field of its
  `SLINKER_NATIVE_SUMMARIES` entry. Without the declaration, every method counts. cli's count
  therefore drops only once its C code has a summary.
- An option value is harmless only if slinker proves it goes solely to base functions that do
  not dispatch, such as `is.null()` and `identical()`. `isTRUE()` calls `length()` and
  `is.na()`, which can dispatch, so methods of those two generics still count. Any other use
  makes every method count.

In the reach that is left, options are read by `is_dynamic_tty()`, `is_interactive()` and
`get_spinner()`, and `.onLoad` calls `.Call()`, `getRversion()`, `Sys.time()`,
`asNamespace()` and `environment()`. Each needs a rule for the classes it can return.

The two effects left are `options()` in `.onLoad` and `cat()` in `ansi_show_cursor()`.

## Building the S3 rule

The registration edges come from `process_s3` in `analysis/activation.rs`, and `load_reach` in
`analysis/dependencies.rs` follows them. The classes and the reach depend on each other, so
repeat until neither grows. Methods for implicit classes and `default` always count. Write one
test for each source of classes listed above, and first check that each one fails with the
rule left out. Compare original and generated behavior with the dependency absent, installed
and loaded.

Check first whether a hook that never mentions its own namespace can already miss a method:
`sapply()` on a classed list can call a registered `as.list` method, and the registration
edges are followed only when the hook reaches its namespace.

`cargo dev load cli::ansi_strip --nodes` lists the reach, and `--why cli::NAME` shows a path.

## The other blockers

- `Sys.time()` and the timer thread in the load hook.
- C code that uses `R_GetCCallable` and `GetProcAddress`, and has no
  `SLINKER_NATIVE_SUMMARIES` entry.
- S4 class definitions for `cli_boxx`, `cli_rule` and `cli_tree`.
- `do.call()` and `exists()` with computed names.
- cli's own namespace used as a value.
