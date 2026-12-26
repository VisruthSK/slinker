# Leave out code for other platforms

A generated package runs only on the platform it was built for: `.slinker_check_target()`
stops it when the R version, `R.version$os` or `R.version$arch` differs. Analysis does not use that yet.
It follows both sides of a test such as `.Platform$OS.type == "windows"`, so a Windows build
keeps, and is blocked by, code that only runs on Unix.

```r
# dep, Linked, built on Windows
home <- function() {
  if (.Platform$OS.type == "windows") Sys.getenv("USERPROFILE") else unixpkg::home()
}
```

A Windows build should drop `unixpkg` and anything in it that blocks. A Linux build of the same
source keeps it.

## How common it is

`if` tests on the platform in 24 installed packages, counted on Windows with R 4.6.2 by matching
text such as `OS.type`, `sysname` and `is_windows`. 110 tests in 15 packages.

| Package | Tests | Package | Tests |
| --- | --- | --- | --- |
| ps | 23 | askpass | 5 |
| processx | 16 | knitr | 4 |
| pkgbuild | 15 | data.table, httr2, pkgload | 3 each |
| cli | 13 | openssl | 2 |
| rmarkdown, xfun | 10 each | fs, sys, withr | 1 each |

## What it would clear

Blockers on Windows with each package Linked and nothing External, before and after replacing the
tests Windows fixes with constants, 25 December 2026:

| Package | Tests replaced | Before | After |
| --- | --- | --- | --- |
| cli | 8 | 93 | 92 |
| processx | 14 | 108 | 108 |
| ps | 2 | 14 | 14 |
| callr | 5 | 268 | 268 |
| pkgbuild | 8 | 404 | 402 |
| xfun | 11 | 32 | 31 |
| rmarkdown | 10 | 773 | 772 |

Linux was not counted, and neither were the tests in ps on `ps_os_type()[["WINDOWS"]]`.

Namespace guards already attach a condition to most facts and skip them when it is false, which
can be reused. The rest is estimated at 500 to 700 lines plus tests on three systems.

## What R already does

Installing a package drops the `R/unix` or `R/windows` files that do not apply and compiles
native code for one platform. Linked packages are read from an installed library, so only tests
inside functions are left.

## Which tests count

A test counts only if the checked target fixes its answer:

- `.Platform$OS.type`, `.Platform$file.sep` and the other `.Platform` fields that depend only on
  the operating system;
- `R.version$os`, `R.version$arch` and the fields of `version` and `R.Version()` that repeat them;
- `==`, `!=`, `identical()`, `%in%`, `!`, `&&`, `||` and `switch()` over those and constants;
- `if (test) return(...)` and `if (test) stop(...)`, which make the rest of the function unreachable.

The names must resolve to base R. A package that defines its own `.Platform` does not count.

`Sys.info()` asks the running system, and `Sys.info()[["release"]]` differs between two machines
with the same target. `[["sysname"]]` can count only if every value of `R.version$os` slinker
accepts is shown to have one `sysname`. `processx:::is_linux()` tests it that way. Environment variables, `file.exists()` and `Sys.which()` never count.

The answer comes from the target recorded in `ProgramIr`, never from the machine running slinker,
and the generated package checks the same target before any of its code runs.

## What is left out

The side that cannot run adds nothing to retention: no functions, packages, resources or
blockers. Its text stays in the function, so `body(f)` and printing do not change.

## Traps

- The Root keeps every binding it defines, including a function only Unix code calls. Its own
  tests or users may call that function directly on Windows.
- A test can mock a helper such as `is_windows()` in the Root to reach the other side.
- The byte-compiler and `codetools` read both sides. Code that cannot run must still parse and compile.
- An erased side that assigns a variable still makes that name local in the function.

## Decided

- Slinker sees through helpers such as `is_windows <- function() .Platform$OS.type == "windows"`
  in Linked packages, where nothing outside can replace the helper. It does not for helpers the
  Root defines, because its tests can mock them.
- Reaching erased code raises the same error as any removed function, naming the platform the
  package was built for.
- An External package that only the other platform uses leaves the generated `DESCRIPTION` when
  only Linked code asked for it. It stays when the Root declares it.
- This goes in after 0.1.0.

## Acceptance

- The example above builds on Windows without `unixpkg` and on Linux with it. Both match the
  original with the dependency absent, installed and loaded.
- A test on `Sys.info()[["release"]]`, an environment variable or a shadowed `.Platform` keeps both sides.
- A blocker on the side that runs still blocks.
- CI runs the same fixture on Windows, macOS and Linux, and each keeps a different side.
- Blocker counts before and after for the packages in the table, on Windows and Linux.
