# Oak patches

Oak is the part of [Ark](https://github.com/posit-dev/ark) that works out what names
mean in R code. `oak_semantic/` is Ark's copy at the revision pinned in the root
`Cargo.toml`, with these patches applied in order. To rebuild it, run
`python vendor/oak/update.py`. CI checks that the copy matches.

## Follow R's evaluation rules

- **0001** Every parameter exists before any default value runs, so a default can use a
  later parameter.
- **0002** A `for` loop evaluates its sequence before setting the loop variable.
- **0003** In `f <- function() f()`, the body can see `f`.
- **0004** `break` and `next` can leave a loop body early, so later assignments in the
  body may not happen.
- **0005** R may never evaluate an argument, or the right side of `&&` and `||`.
  Assignments made there are only possible, not certain.
- **0007** Code after base `stop()`, `return()`, `q()` or `quit()` does not run.
- **0016** `names(x) <- v` calls `names<-`, not `names`.

## Read names and strings as R does

- **0008** Arguments can be matched by a shortened name.
- **0009** Escapes in strings are decoded, so `"\x61"` is `"a"`.
- **0013** Escapes in backtick names are decoded too.

## Answer more questions

- **0006** Which variable `<<-` changes, and whether it certainly exists by then.
- **0010** Which functions operators and other syntax call, such as `+`, `[` and `if`.
- **0011** Every function call in the code.
- **0012** Which expressions a value can come from, and whether that list is complete.
- **0021** The same question for values made by `if` and `{ }`, plus the names a value may take from outside the file.
- **0022** The names that quoted code mentions, as in `quote(f(x))`.
- **0014** What must be true when a condition is true. `a && b` means both are.
- **0015** The number of a scope, so that other code can refer to it.
- **0017** Which arguments may read names from data, as in `with(data, x)`.

## Use less time and memory

These do not change any answers.

- **0018** Branches share what they know about names until one of them changes it.
- **0019** Names are not copied while scanning code.
- **0020** Names are read directly from the source tokens.
