# Declarations

Anything slinker cannot prove blocks the build. A declaration can supply the missing fact where the code is the author's own.

A retained function can promise slinker what a value can be, with base R's `declare()`:

```r
f <- function(x) {
  declare(slinker(x = one_of(s3("foo"), s3("bar", "parent"))))
  pkg::generic(x)
}
```

Slinker trusts every well-formed declaration. It does not check that the promise holds, and a wrong one can change what the generated package does. Declare only what the code itself cannot show, and only what is true for every call. A declaration covers what it says and nothing more.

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

`do.call`, `lapply` and the other functions that also accept a function's name then take `app[[type]]` as a function. Only `names(x)` is accepted, and it cannot be combined with other alternatives.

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

## `evaluated_in()`

`expr = evaluated_in(envir)` declares that the code in `expr` is only evaluated in `envir`, a variable of the same function:

```r
run <- function(text, envir) {
  expr <- parse(text = text)
  declare(slinker(expr = evaluated_in(envir)))
  eval(expr, envir)
}
```

Slinker then accepts `eval(expr, envir)`. When the declared binding holds text, it also accepts `eval(parse(text = expr), envir)`. Any other `eval()` still blocks.

The declaration does not say what the code names. Slinker does not see those names, so it does not keep the functions behind them, and code that calls a removed function fails with an error saying slinker removed it.

## `evaluated_as_glue_in()`

`message = evaluated_as_glue_in(.envir)` declares that the `{}` parts of the text in `message` are evaluated in `.envir`:

```r
inform <- function(message, .envir = parent.frame()) {
  declare(slinker(message = evaluated_as_glue_in(.envir)))
  show(glue_text(message, .envir))
}
```

The declaration also promises when the code runs: during the call the text is given to, and never after that call returns.

Slinker follows the declared parameter to every place that gives it text, through the parameters of other functions. It analyzes the code between the braces as if it were written in place of the text:

```r
f <- function(x, user) inform("Found {length(x)} files for {user$name}")
```

Calls, operators, local functions and S3 generics inside the braces follow the same rules as any other code in `f`, and what blocks there blocks here too. `...` can be declared this way too.

Some code blocks only because it is in text:

- Code slinker would have to rewrite, because it cannot rewrite text. That includes `{pkg::name}` in the Root, and in any text given directly to a call, when `pkg` is Linked.
- Code that changes the function around it, such as `{x <- 1}`.
- Text inside the code that is itself declared this way, as in `{inform("{x}")}`.

Slinker must be able to read the text. It reads literal strings, and literal strings joined by `c()`, `list()`, `unlist()`, `paste()`, `paste0()` or `as.character()`, held in a local variable or chosen by `if`. Each opening brace must be closed in the same string, and the code inside must be complete R code without comments. Any other text blocks, because code inside its braces could use any function. That includes text given by the package's user, by an option, or by a caller slinker cannot see.

Text held in a variable may be evaluated later than the line it is written on. It blocks if a name its code uses can be given another value after that line:

```r
text <- "{label(x)}"
label <- function(x) toupper(x)
inform(text)
```

The text must be evaluated in the frame it is written in. Slinker accepts an environment left to a `parent.frame()` default, given as `environment()`, or passed on through a parameter from one of those. Any other environment blocks, because the names could mean something else there.

Doubled braces are text. So are cli's styles and plurals: `{.cls {x}}` only evaluates `x`, and `{?is/are}` evaluates nothing. A style whose content is also complete R code, such as `{.val -1}`, is analyzed as that code as well.

Values are not code: `inform("Hi {name}")` builds whatever `name` holds.

## Rules

A binding takes one kind of declaration: `s3()`, `strings()`, `callables()`, `one_of(names())`, `used_only_in_error_messages()`, `evaluated_in()`, or `evaluated_as_glue_in()`.

A malformed declaration is an `InvalidDeclaration` blocker. Everything inside `declare()` is inert for analysis.
