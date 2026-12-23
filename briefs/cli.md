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

1. **List members.** `.onLoad` calls `err$onload_hook()`. `err` is a list of functions, and
   reading it counts every member as run. The syntax side can name the field in `err$x`, but
   the worker does not record element names. `err` has a class, so a `$` method for that
   class must be ruled out. Any other use of `err` must still count every member.
2. **The callr handler.** `--private-option` drops the handler only if no Linked code may
   read the option. `code_theme_opt()` calls `getOption(option)` with a parameter, which may
   name any option. Following the fixed strings its callers pass would settle it.
3. **S3 methods.** Activating a namespace counts its registered methods as run. Calls to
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

The two effects left are `options()` in `.onLoad` and `cat()` in `ansi_show_cursor()`.

## The other blockers

- `Sys.time()` and the timer thread in the load hook.
- C code without a `SLINKER_NATIVE_SUMMARIES` entry.
- S4 class definitions for `cli_boxx`, `cli_rule` and `cli_tree`.
- `do.call()` and `exists()` with computed names.
- cli's own namespace used as a value.
