# Calls that keep their original text

A Linked function that calls `dep2::bad(x)` is rewritten to look `bad` up in the private
runtime. The value is the same, but R shows the rewritten call. `conditionCall()` on an
error, the `Error in ...` line and `deparse(body(f))` contain
`(base::getExportedValue(base::asNamespace("root")[[".slinker_runtime"]]...))(x)`.

The author wants these calls to read like the original. This is not scheduled yet.

## Approach

Leave `dep2::bad(x)` as written and give each Linked namespace a private `::` that looks in
the private runtime first and uses base R's `::` for everything else. A prototype showed the
original text in error calls and function bodies, before and after byte compilation. It
would also accept functions that block today only because they need a rewrite.

## Settle before building

- Quoted code evaluated outside the namespace does not see the private `::`. In the
  prototype `quote(dep2::f(1))` evaluated in the global environment failed. Quoted code
  would keep the current rewrite.
- `R CMD check` may report `dep2::` as undeclared, because the generated `DESCRIPTION` drops
  `dep2`. Test this on Linked and Root code first.
- Cover `:::`, and code that already defines or shadows `::`.
