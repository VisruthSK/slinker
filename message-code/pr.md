Code inside `{}` of text declared with `evaluated_as_glue_in()` now gets the same analysis as code written at that place.

```r
f <- function(x, user) cli::cli_text("Found {length(x)} files for {user$name}")
```

Slinker parses `f` a second time with the code where the string is. The replacement has the same length, so positions in the rest of `f` stay the same. Only the facts inside the string are added, and they go through `process_facts` like any others. The separate rules from https://github.com/VisruthSK/slinker/pull/171 are gone.

Draft: tests, counts and the list of changed cases are still to come.
