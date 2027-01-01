# Declarations

Anything slinker cannot prove blocks the build. A declaration can supply the missing fact where the code is the author's own.

A retained function can promise slinker what a value can be, with base R's `declare()`:

```r
f <- function(x) {
  declare(slinker(x = one_of(s3("foo"), s3("bar", "parent"))))
  pkg::generic(x)
}
```

## `s3()`

`s3("a", "b")` is one exact class vector; `one_of()` lists alternatives; classes are literal strings. The declaration applies to the binding throughout the function wherever it appears, and nested functions that capture the binding may narrow it but never widen it. Assigning the binding again after the declaration, or changing its class, blocks. Changing its elements or names does not, unless a declared class is an implicit one such as `integer`, where changing elements blocks. When every call of an S3 generic passes a declared class, only the matching methods and `.default` are retained.

## `strings()`

`strings("a", "b")` declares the exact strings a binding can hold. A declared binding passed as the name to `get`, `get0`, `exists`, `match.fun`, or `do.call` retains each declared name as a static one would; as the package of `asNamespace`, `getNamespace`, `loadNamespace`, `requireNamespace`, or `system.file(package =)`, each declared name is checked as a literal would be, and one that names a Linked package still blocks because a computed value cannot be rewritten to its private namespace; as the generic of `UseMethod`, each declared generic is dispatched. A computed environment still blocks.

## `callables()`

`callables(pkg::f, pkg:::g, h)` declares the exact functions a binding can hold; a bare name resolves where the declared binding is used. A native routine whose audited summary invokes a callback argument links each declared callable when that argument is a declared binding, instead of blocking because the parameter's value is unknown. A declared binding passed as the function to `do.call` or base `lapply`, `sapply`, `vapply`, `Map`, `Filter`, or `Reduce` likewise retains each declared callable.

## `one_of(names())`

`type = one_of(names(app))` declares that `app[[type]]` is one of the functions stored in `app`, a variable of the same function:

```r
run <- function(app, type, args) {
  declare(slinker(type = one_of(names(app))))
  do.call(app[[type]], args)
}
```

`do.call`, `lapply` and the other functions that also accept a function's name then take `app[[type]]` as a function. Only `names(x)` is accepted, and it cannot be combined with other alternatives. The declaration blocks if `app` or `type` changes after it, or if the code shows that the chosen member is text or another constant.

## `used_only_in_error_messages()`

`frames = used_only_in_error_messages()` declares that what a function finds through `frames` only ends up in an error message or its backtrace:

```r
describe_call <- function(i) {
  declare(slinker(i = used_only_in_error_messages()))
  environmentName(topenv(environment(sys.function(i))))
}
```

In that function, slinker accepts `sys.function()` with a frame, `loadedNamespaces()`, computed names in `get()`, `get0()`, `mget()`, `exists()` and `asNamespace()`, and namespaces that slinker cannot identify. The same code still blocks in every other function.

The text can differ from the original. A Linked package has a private namespace name in the generated package, and removed functions are missing, so code that reads the backtrace can see the difference.

The declaration blocks if the function runs, evaluates or changes what it finds there.

## Rules

A binding takes one kind of declaration: `s3()`, `strings()`, `callables()`, `one_of(names())`, or `used_only_in_error_messages()`.

Declarations are contracts, not heuristics; a malformed one is an `InvalidDeclaration` blocker. Everything inside `declare()` is inert for analysis.
