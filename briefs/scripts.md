# Scripts (#6)

Slinker takes one R script and writes two things: a slinked script and an ordinary
source package holding its Linked dependencies. The author installs the package and
runs the slinked script.

```r
# analysis.R                      # analysis.slinked.R
library(dplyr)                    library(DBI)
library(DBI)                      library(analysis.deps)
x <- filter(df, a > 1)            x <- filter(df, a > 1)
y <- stringr::str_trim(s)         y <- analysis.deps::str_trim(s)
```

Here DBI is External and the other packages are Linked.

## Decided

- `library()` calls for Linked packages are removed. One `library()` call attaches the
  generated package.
- `pkg::f()` calls to Linked packages are linked and rewritten.
- Every `library()` call comes before any other code. Anything else blocks.
- Datasets the script uses from Linked packages are exported as data.
- `library(tidyverse)` blocks, because it attaches packages from `.onAttach`. The
  diagnostic tells the author to list the packages.
- `source()` blocks at first. Later, a literal `source("helpers.R")` is treated as if
  the file were inlined at the call, and the combined script follows the same rules.
- When Linked functions share a name, the one a bare `f` resolves to is exported as `f`
  and the others as `pkg.f`. If no bare `f` is used, all of them are exported as `pkg.f`.
  A `pkg.f` name that is already taken blocks.
- A Linked package with an `.onAttach` hook blocks unless slinker can prove the hook
  only prints a startup message. Packages it attaches through `Depends` are treated as
  if the script had listed them.
- `slinker build analysis.R` writes `analysis.slinked.R` and an `analysis.deps/` source
  package beside the script.

## Proposed

- Never run the script during a build.
- Keep External `library()` calls in their original order and attach the generated
  package last. Export an attached name only if it resolved to a Linked package in the
  original script. A name that an External package won is not exported.
- Give the script its own Root kind. Its code runs in the global environment, and much
  of the analysis assumes the Root is a namespace.
- Use Oak's existing tracking of attached packages. Extend Oak if it falls short.

## Open

- How inlining preserves what `source()` does differently, such as not printing
  top-level values.

## Done when

The original and slinked scripts run in clean sessions with the same output, conditions
and written files. The slinked script passes with the Linked packages absent, installed
and already loaded. Fixtures cover masking between Linked and External packages, a
script-defined S3 method called from Linked code, and a dataset.
