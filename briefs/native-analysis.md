# Analyzing compiled code

Approved, not built. It replaces most hand-written `SLINKER_NATIVE_SUMMARIES` entries with
facts read from the compiled library slinker ships: `.dll` on Windows, `.so` on Linux, and
`.so` or `.dylib` on macOS.

Read the library, not the C source. Installed packages have no source, a downloaded copy may
not match the build, and macros and build flags change what is compiled. A Root's staged
library gets the same check, but proves only the build for that platform.

## What slinker needs to know

- Which R functions compiled code can call, so none is dropped.
- Whether it can create an object with a class, for the S3 rule in [Linking cli](cli.md).
- Whether it looks up a namespace by name, which would find the original package.
- Which session effects it can have during load.

## What was measured

On 2026-12-22, over 209 installed Windows libraries:

| Library | Count |
| --- | --- |
| Imports an R function that evaluates code or fetches another package's C function | 111 |
| Imports a function that sets attributes | 137 |
| Can look up functions while running (`GetProcAddress`, `LoadLibrary`) | 50 |
| None of these, such as fansi, askpass and MASS | 57 |

The 57 use 144 different R functions between them. All 209 use 546. Linux and macOS libraries
have not been measured.

cli's library contains the names of all three R functions its C code calls:
`progress_c_update`, `progress_c_done` and `progress_altrep_update`. Only 9 of cli's 575
functions are named in it.

## Level 1: it cannot call R

List the functions the library imports. Keep the ones the target R library exports, so the
test is the same on every platform. If all of them are on an audited list of functions that
never run R code, the library has no callbacks. Any function not on the list blocks.

- `dlsym`, `GetProcAddress` and similar imports fail this level.
- Every library it loads that is not part of R or the system needs the same check.
- If it also imports nothing that can set an attribute, it creates no classed objects.
- `Rf_warning` and `Rprintf` run no callback, but they are effects if called during load.
- `Rf_error` and `Rf_warning` can run handlers. The R code that sets a handler is analyzed.

## Level 2: it can call R by name

Keep every function of the package whose name appears in the library, and treat it as called
with unknown arguments. `NativeFacts::callbacks` already represents this.

This finds names, but does not prove there are no others. C can build a name while running,
and a C++ compiler can store a short string inside instructions. Compilers can also store
one name as the end of a longer one, so the search must match endings too. A missed name
reaches the error saying slinker removed the function, unless other code hides that error.

Block when the library can look up a namespace by name (`R_FindNamespace`, or text such as
`asNamespace` or `cli::`), because the original package may be absent or another version.

## Crates

- `object` reads PE, ELF and Mach-O, and is already in `Cargo.lock`.
- `iced-x86` decodes x86 instructions. It could prove which names reach `Rf_install()`, but
  Apple and other ARM machines need a second decoder. Not needed for levels 1 and 2.
- `tree-sitter-c` and `clang` read C source. rchk analyzes R packages through LLVM, but
  needs source and runs on Linux.

## Decisions

Decided on 2026-12-22:

- Level 1 may replace an audit. The list of safe R functions is something slinker maintains
  for each R version.
- Level 2 may accept a package by keeping the functions its library names. A name built while
  running can be missed, and then fails with slinker's error for removed functions. slinker
  already accepts this for names computed in R code.

## Tests

For each level, compile small fixtures on all three platforms and compare the original with
the generated package. Cover a callback by fixed name, a name built with `sprintf()`, a
function found with `dlsym()`, a callback in a second library, a classed result, and a
namespace lookup.
