# Build semantics

A successful build preserves the behavior of the original package within slinker's supported profile. When slinker cannot establish that, the build fails rather than silently changing semantics.

## Root, Linked, and External packages

The Root keeps every binding it defines and its real installed-package behavior, including package metadata, help/documentation databases, and normal root namespace identity. Linked dependency packages are synthetic: only semantically retained bindings, imports, resources, datasets, S3/native obligations, and lifecycle behavior are materialized, and every other original binding name is a stub that errors when read. External packages stay installed dependencies of the generated package.

The imports environment of the Root and of each Linked namespace holds every name the installed namespace imports from a Linked package, resolved as R fills it: imports keep their installed order and a later import of a name replaces an earlier one. An import whose binding the program retains holds that binding; every other Linked import is a stub that errors when read, and an unreached import from any other package is left to that installed package, so a re-exported import stays exported and lookups through the imports environment find the same names as the original. Export tables keep every original export. A name that a Linked package imports and exports again is followed to the package that defines it, through any number of packages, whether it is imported or read with `::`. `:::` does not find such a name in R, so it blocks. Registering an S3 method with an unqualified generic retains the generic that the namespace's own bindings or imports supply. An `import()` of a package whose exports are unknown fails the build.

R's compiler builds its own version of about 230 base functions, and the values of `pi`, `T` and `F`, into a function unless the package has a binding of that name when it compiles. A generated package gets its Linked imports, and the Root's bindings carried as objects, only at load. So each namespace has one table of the names it gets at load and where each value comes from. At install, before R compiles the Root's functions, those names are declared from the table, and at load they are filled in from the same table. Names from `R/sysdata.rda` are not declared, because R compiles a package before it loads them. A Linked package that keeps a name the compiler treats specially there, such as `pi`, blocks when the program retains it: its functions are compiled only after the data is in place. It also blocks when code writes such a name into its namespace, as a load hook can, unless the installed package already has it.

## Linked namespaces

Each Linked namespace is built under the private key `<Root>:<Linked>`, which is not a valid package name, so the generated package never occupies or reaches the real package's name: the real package can be installed and loaded before or after it, and both copies coexist. The key is in the namespace registry only while the generated `.onLoad` needs it to unserialize payloads and register delayed S3 methods; it is removed before the Root's own `.onLoad` runs, or when loading fails, so `loadedNamespaces()` never lists it. Rewritten code reaches a Linked namespace through a table in the Root namespace.

The namespace spec keeps the original name and version, so `getNamespaceName`, `environmentName`, `.packageName`, and function printing report the original package. Linked namespaces keep their full original export table; a binding that tree-shaking removed becomes an active binding that stops with "`pkg::name` was removed by slinker because the build never reached it", so `exists()` and export reflection answer as the original does. Payload closures are serialized with their Linked namespace references under the private keys, so they unserialize into the private namespaces.

## Licenses

Every Linked package's installed `DESCRIPTION` and top-level license, copyright, notice, and author files are copied to `inst/slinker/licenses/<package>`, and `inst/slinker/LICENSE.note` lists each package with its version and `License` field. The Root's own `License` field is unchanged; slinker does not judge whether the licenses are compatible.

## Payload bundles

Retained bindings that are not relocatable source are carried as one payload bundle per Root or Linked namespace: one R `serialize()` of those bindings, restored into the namespace by one `unserialize()`. Within a bundle R preserves sharing, cycles, private environments with their parents, closure enclosures, and attributes. Installed packages already hold separate copies of any environment they captured from each other, so identity never has to cross a bundle; the build blocks if the target R reaches one environment or other reference object from two bundles, since separate bundles would split it.

Finalization records the foreign namespaces each bundle refers to: Linked ones activate before the bundle is restored, External ones are loaded first, and a reference to the Root namespace or to a package outside the retained program blocks. Preflight compares that set with the namespace references the target R actually resolves when restoring the serialized bytes and blocks on any difference, because R silently substitutes `.GlobalEnv` for a namespace it cannot load while unserializing.

## Rewritten code

Linked code keeps `pkg::f` and `pkg:::f` as written, so errors, function bodies and formula terms show the original text. When a build keeps such a call, every Linked namespace has its own `::` and `:::` in its imports environment. They look in the private runtime first, raise an error for a Linked binding the build removed, and pass every other package to R's `::` and `:::`.

The private operators are found only by code that runs under a Linked namespace, so some calls are rewritten to name the private runtime directly:

- every call in the Root, whose errors and function bodies therefore show the rewritten text;
- a call written in an argument to an External function or to a function slinker cannot identify;
- a call written in an argument to a function or operator of base, stats, utils or methods that passes the argument's code on. Functions that dispatch to methods, such as `format()`, `c()`, `length()`, `[` and `+`, do so, and so do `local()`, `with()`, `lapply()` and others. Slinker works this out from the installed R;
- a call written in an argument to a Linked function that may read the argument's code: it takes `...`, uses `substitute()`, `match.call()`, `sys.call()`, `environment()` or `parent.frame()`, dispatches to methods, calls a function it is given, or calls a function that may read its caller's frame or call. An argument to a function defined inside the calling function counts too;
- a call to a Linked function that may read its own call: it uses `match.call()` or `sys.call()`, dispatches to methods, or calls such a function;
- a call in a function whose environment does not lead to a Linked namespace.

A call inside a formula in Linked code keeps its text, because model terms and coefficients take their names from it. A formula carries the environment it was written in, so modeling functions find the private copy there. The rare exception is a function that takes the formula's code and runs it outside the Linked package: it may not find the private copy, and then uses an installed one or fails.

Other code that names a Linked namespace, including its own (`asNamespace("pkg")`, `requireNamespace("pkg")`), is rewritten to the private namespace. A payload closure containing such a site is rebuilt from its rewritten source and replaces the original in its binding before the payload is serialized; the build blocks if the closure sits inside a list or attribute, or if the original is still referenced from anywhere else in a payload. A computed name that resolves to the Linked package itself is a dynamic namespace target.

Static `asNamespace`, `getNamespace`, `loadNamespace`, `requireNamespace`, and `packageVersion` calls on a declared dependency are rewritten: a Linked target to its private namespace, invisible `TRUE`, or its recorded version; an External one stays as written. Naming a package that `DESCRIPTION` does not list in `asNamespace`, `getNamespace`, `loadNamespace` or `requireNamespace` blocks, installed or not, and the message says to add it to `Imports` or `Suggests`. So do `find.package` on a Linked package and arguments the private namespace cannot honor, such as `lib.loc` or `versionCheck`. Duplicate, ambiguous, or unsupported arguments block instead of disappearing in a replacement.

Linked `pkg::name` retains the original export name and performs `getExportedValue` on the private namespace. An unexported target blocks before publication. Internal `pkg:::name` remains a binding lookup. Lazy-data access follows its separate checked dataset plan.

`isNamespaceLoaded("pkg")` and `"pkg" %in% loadedNamespaces()` answer `TRUE` for the Linked package itself or one its code imports. `getExportedValue`, `getNamespaceExports`, `getNamespaceName`, `getNamespaceVersion`, `getNamespaceInfo`, `utils::getFromNamespace`, and `utils::assignInNamespace` receive the private namespace, and `utils::packageDescription` reads the Linked copy's installed metadata, which the generated package ships.

A Linked loaded-state query without an established self or effective-import relationship blocks. Guard pruning uses the same relationship. Every effective import requires activation even when none of its exported bindings is retained; dependency initialization preserves installed import order. An External package that the Root, or a Linked package loaded by the Root's effective imports, imports loads in that order even when nothing it exports is reached, so its load hook and S3 registrations take effect.

`requireNamespace(x)`, `isNamespaceLoaded(x)`, `utils::packageVersion(x)` and `asNamespace(x)` may name the package while running. If `x` is a Linked package, the private copy answers; any other name gets R's normal answer. That normal answer can load the package, as in the original, and with it the real copy of a Linked package that it imports. The private copy keeps giving the same answers beside it. Other arguments than `quietly` block. So does every such question in a program that requires a package, directly or through a Linked one, which no code uses: the original always has it installed, and the generated package leaves it out. `isNamespaceLoaded(x)` blocks if the program has a Linked package that is reached only through `dep::f`, because the original has not loaded it before its first use. `asNamespace(x)` blocks unless its value only goes to `environmentIsLocked()`, `isNamespace()` or `.getNamespaceInfo(, "path")`, and that path may only be compared with `""`, directly or by every caller of the function that returns it.

Raw `loadedNamespaces()` observations block, and so does `.libPaths()` without arguments in Linked code. The exception is `file.path(.libPaths(), x)` where `isNamespaceLoaded(x)` was `FALSE` for the same variable, which is never reassigned: `x` is then not Linked. So do `installed.packages()`, `sessionInfo()`, `getAnywhere()` and `.packages(all.available = TRUE)`, whose answers depend on whether the real dependency is installed or loaded. A function that takes a package name, such as `requireNamespace`, `getNamespace` or `isNamespaceLoaded`, blocks when used as a value, because it can name a Linked package. Literal membership uses the checked base operations and the same settled loaded-state fact. Linked lifecycle hooks require an established effective-import load boundary; delayed runtime activation with those effects blocks. Shared S3 registrations retain the documented registry exception.

Reading the `exports`, `spec`, `dynlibs`, or `S3methods` field of a namespace's `.__NAMESPACE__.` environment, lexically or through `$` or `[[` on `asNamespace("pkg")` or any other namespace value, or through `getNamespaceInfo`, answers as the original, since a Linked namespace reproduces them: `dynlibs` names the loaded native components with their `useDynLib` aliases; and `S3methods` lists the registrations the generated namespace holds, with a delayed generic's column reporting the original package name, never a private key. Any other field, including `path`, blocks on a Linked namespace, and on a computed namespace whenever a Linked package is retained.

The import records of the Root and of each Linked namespace have one more entry than in the original. It is named `base`, comes last, and lists the imports and the names filled in at load. R's compiler looks up where a name comes from by reading these records from the end and loading each package it passes, so the entry keeps it from using base's version of a name, or an installed copy of a Linked package. Code in the program that can read the records blocks: `getNamespaceImports`, `getNamespaceInfo` with `"imports"` or a field that is not known, and the `imports` field or the whole of `.__NAMESPACE__.`. Reading the records of a package that stays installed, such as `stats`, is accepted.

Namespace-producing expressions carry explicit use obligations. Proven `$` and `[[` reads and literal `get` lookups retain the binding; supported metadata consumers keep their checked operation. Unproved consumers and escapes block. `as.list`, `as.list.environment`, `mget`, and `eapply` over a Linked namespace block because they would force removed-binding stubs. Root namespace enumeration and reads of generated support bindings or the replaced `.onLoad` block, whether written as a bare name or through lookups by name such as `exists(".onLoad")`. `ls` can read a Linked namespace's complete original name set when lifecycle and native initialization cannot add names.

`environment(f)` is resolved from where `f` came from, not from its name. If `f` is a package's function, the result is that function's environment, usually its namespace. The same holds when `f` is fetched with `getExportedValue()` or `getFromNamespace()` and both names are string constants. If `f` is returned by a package function that always returns a function it has just created, the result is the environment of that call. Its variables may be read with `$` or `[[`. One may be changed if it is a local variable, not an argument, and the creating function only ever passes it to calls as a plain value, so the change cannot decide which code runs. Every other case blocks, including a function changed through a replacement such as `f(x) <- value`. Setting its class or attributes is allowed. `identical()` may compare a package's namespace with another known namespace or with `topenv()`. It may compare an unknown environment only with an External namespace or base's, because linking cannot change that answer. `topenv()` and `parent.env(environment())` give the function's own namespace under the same rules, and `parent.env(parent.frame())` is unknown. `environment`, `topenv` and `parent.env` block when used as values, except that `lapply()` and similar functions may apply `parent.env`, as in `lapply(sys.frames(), parent.env)`.

`attachNamespace`, `unloadNamespace`, `path.package`, `library.dynam`, `citation`, `vignette`, `help`, and `data(package =)` on a Linked package block. Functions from methods, stats and utils follow the same rules when they are neither imported nor written as `pkg::f`, since R then finds them on the search path. Three of them cannot be redirected there: `packageVersion()`, `packageDescription()` and `getFromNamespace()` block when they name a Linked package or a computed one.

With rlang External, `rlang::is_installed` and `rlang::check_installed` on a declared Linked package answer `TRUE` and return invisibly without consulting the real installation, and `rlang::ns_env`, `ns_imports_env`, and `ns_exports` receive the private namespace; a version requirement on the check blocks.

A Linked package's call to an External function blocks if that function can reach its caller's frame, because it could look up a function there that slinker removed. Slinker reads the External function and the R functions it calls, in any package. It counts frames, so a helper that reaches only the External function's own frame is accepted. A helper that looks through the whole call stack, for example to record a backtrace, counts as reaching the caller. This makes most rlang functions block, because they can call `rlang::abort()`, which looks through the call stack. An External function used as a value, as in `lapply(x, ext::f)`, blocks if it can reach any frame above its own, because slinker does not know which function will call it. The S3 methods of an External generic count too, wherever an External package registers them. Compiled code that looks up its caller is not detected.

### Rewrite verification

Preflight has the target R check every rewritten code unit before any payload is serialized. Each planned site must be one whole expression of the original, and the rewrite must parse to exactly the original parse with those sites replaced by their planned expressions, compared as R language objects, so layout and comments may differ but nothing else may. A rewrite that is valid R but changes unrelated code, operator precedence, or the structure around a site blocks the build. Code without rewrites must deparse to the shape analysis recorded.

## S3 registrations

R processes the generated `NAMESPACE` before the generated `.onLoad`, so it may name only what exists before Linked activation: imports from packages that come with R, Root functions defined by source, and base. Finalization splits the Root's imports and `S3method()` registrations at that boundary. Linked imports, imports from other External packages, which load in the original import order among the Linked packages, and registrations whose generic or method is found through a Linked namespace or binding or through a Root binding restored from a payload (`format.cls <- pkg::fn`, `gen <- pkg::gen`), are performed by the generated `.onLoad` after the Linked packages it imports load, so they reach the private copy and register where the original does; the rest stay in the generated `NAMESPACE`. A registration also waits for activation when bootstrap could register the same method: a Linked package registers the same generic and class, has an `.onLoad`, or bootstrap loads an External package. The Root's method then replaces the dependency's, as in the original. This covers a generic that lives in a Linked namespace, whether imported (`S3method(gen, cls)`) or qualified (`S3method(pkg::gen, cls)`). Registrations a Linked `NAMESPACE` qualifies with a Linked package, and `registerS3method(..., envir = asNamespace("pkg"))`, target the private namespace too. A registration qualified with a Suggests-only package stays keyed by the real package: it registers when that package loads, before or after the generated one, as in the original, and its method is retained without inspecting the optional package. An External package that depends on a Linked one, directly or through other packages, blocks, because each would use its own copy; pass the shared package to `--external`.

Dispatch from a namespace's own code also finds an unregistered `generic.class` function defined in that namespace, for any generic: R looks in the calling environment before the registry. A retained call from a Root or Linked namespace to a function whose installed definition dispatches on S3 retains that namespace's `generic.*` bindings, whatever the generic's home (base, an External package, or another Linked package). The target R, not a name pattern, decides what dispatches: a closure dispatches on the literal generics of its `UseMethod` calls and on its own name when it is an internal generic; a primitive dispatches on its own name and on its S3 group (`Ops`, `Math`, `Summary`, `Complex`, `matrixOps`), and `as.numeric` and `seq.int` also on `as.double` and `seq`. An External callee that is a re-export is followed to the namespace that defines it. When slinker cannot tell which methods a call needs, it keeps every `generic.class` binding whose generic exists: a function called `generic` in one of R's own packages or in a package the program uses, or a name the program creates or passes to `UseMethod()`. If a user calls the package with a generic of their own, and a Linked package has an unregistered method for it, the call stops with the "was removed by slinker" error. A method-shaped binding no retained call can dispatch to stays a stub. Call sites are function calls, binary and unary operators, `[`, `[[`, `$`, `@`, and replacement forms, where `names(x)[2] <- v` dispatches `[<-` and `names<-` (and the inner `[`). A lexical method no retained site can reach stays a stub that fails loudly.

## S4

Slinker does not reproduce the S4 classes and methods of a Linked package. These block:

- reaching a Linked binding that is or holds an S4 object, such as a generic, a class generator or an instance;
- Linked code that defines or removes classes or methods when it runs, such as `setClass()` or `setMethod()`;
- Root or Linked code that uses a `methods` function which reads classes or methods, such as `new()`, `is()` or `validObject()`, or that assigns to a slot with `@<-`. This applies only when the original loads a package with S4 classes or methods that the generated package does not load;
- a Linked package with S4 methods on a generic from an External package, such as `show()`, because loading it changes that generic for everyone;
- a compiled library that looks up S4 classes and contains the name of a Linked class, even if no retained R code calls the routine that does it;
- a generic brought in with `importMethodsFrom()`, once code uses it;
- a Root that contains S4 classes, exports S4 classes or methods, or has methods on a generic from a Linked package.

A Linked package's S4 code does not block when nothing retained reaches it. Linked and Root code can use the S4 classes of an External package that the generated package loads.

## Delayed bindings

A top-level `delayedAssign()` that has not run by the end of installation stays delayed: its expression is analyzed as code and runs once, in its own namespace, when the binding is first used. Importing the binding does not run it. It blocks if the expression runs outside its namespace, or defines names in or reads the frame that evaluates it. A binding already forced during installation is an ordinary value.

## Datasets

Demanded datasets must contain passive data: ordinary vectors, lists, pairlists, matrices, and data frames. Analysis inspects nested members and attributes before construction. Functions, environments, expressions, language objects, promises, external pointers, weak references, unsupported ALTREP classes, and other unsupported objects block before publication, including when hidden in an otherwise ordinary vector's attributes.

A Linked package's lazy-loaded data is carried by demand, per target R. Two static forms reach it: `pkg::name`, which R resolves through the namespace's `lazydata` environment after the exports, and `data(set, package = "pkg")`, which copies every object that data set defines into `envir`. The installed `data/Rdata.rds` index maps data-set names to object names, so `data(multi)` demands every object of `multi` while `pkg::beta` demands only `beta`. Each demanded object enters a lazy-load database built by the target R, one per Linked package, under `inst/slinker/datalib/<pkg>/data/`; objects keep their classes, attributes, and per-access identity because the target R serializes them unchanged. The generated `.onLoad` loads that database into the private namespace's `lazydata` environment, so a `pkg::name` rewritten to `getExportedValue` of the private namespace behaves as `::` does, and a `data()` call gets `lib.loc` appended to point at the carried library, so R's own `data()` supplies its semantics, including copying and the returned name. Datasets nothing reaches are never carried. A `data/*.R` script of the Root runs unchanged, so it blocks if it uses a function that does not come with R or that loads packages or evaluates code.

These block: a data set named by anything but a bare name or string (`list = nm`, `c("a", "b")`), `data(package = "pkg")` with no names, a `data()` call with no `package`, which searches the attached packages, a `package` naming an unselected Suggests-only package, a dynamic `package`, a `lib.loc` argument, a data set the package does not define, and a package whose data is stored as files (`LazyData: false`), which `::` cannot see and slinker does not carry. Reading a namespace's `lazydata` field still blocks, as every unreproduced namespace field does.

## Lifecycle

The generated Root `.onLoad` activates Linked namespaces in an order finalization fixes from their imports and activation-time dependencies, running each one's `.onLoad` exactly when the installed package has one, and then restores and calls the Root's original `.onLoad`. A recursive call to the hook reaches that original function and does not repeat bootstrap. An `.onLoad` that slinker did not retain, or a Root `.onLoad` that is not relocatable source, fails the build.

## Native packages

Native opacity widens the demanded native component, not the package's R namespace. A Linked package's installed `libs` directory is copied into the generated package and its library is loaded by the bootstrap, preserving companion files while unrelated R wrappers remain eligible for elimination. A Root keeps its staged native artifacts.

The worker loads each installed library to read its registered routines, so `useDynLib(pkg, .registration = TRUE)` names resolve; a library that fails to load there, for example because its `R_init` asks a package the worker has not loaded for a C callable, blocks with `NativeLoadFailure` rather than leaving its routines unknown.

A Linked DLL is a separate copy that loads next to any real one, and its namespace records it under `DLLs`. String selectors select the corresponding interface in that copy's registered routine table, preserving R's argument validation. `.External2` uses the `.External` registration table and keeps its own calling convention. `getNativeSymbolInfo(name, "pkg")` resolves through the private copy's `DllInfo`; when the DLL forces symbols, name-based operations fail as in the original and stay as written. A string selector that is not a registered routine of its interface, or `getNativeSymbolInfo` without `PACKAGE` on a Linked routine, blocks. Computed selectors block unless they resolve to an established installed native symbol binding; having only one DLL does not establish a selector's identity. A Linked symbol call whose argument count cannot preserve the installed byte-compiled call's behavior blocks. Native code that slinker cannot prove, and that has no summary, blocks.

### Compiled libraries

Without a summary, slinker reads the compiled library itself (PE, ELF or Mach-O). A library blocks when any of these holds:

- It imports something that finds functions while running, such as `dlsym`, `dlopen`, `GetProcAddress` or `LoadLibrary`.
- It loads another library that slinker cannot find. Every library that does not belong to R or the system gets the same check.
- Slinker has no list of safe functions for that R version. R 4.6 has one.
- It can run R code, and it can find a package by name (see below).

The blocker names each function, library or text that caused it. This check covers only the build for the current platform, including for a Root.

#### Libraries that cannot run R code

A library has no callbacks into R when every function it takes from R's shared library is on slinker's list for that R version of functions that never run R code.

"Never run R code" leaves out two kinds of code. The first is R's own code in methods that looks up S4 classes, which `Rf_setAttrib` can run. The second is code that someone else chose: handlers for errors, warnings and interrupts, finalizers run by the garbage collector, event handlers, a promise or active binding stored as `.Random.seed`, a promise in a list used as names or converted by `Rf_coerceVector`, and the C methods of an ALTREP object, user-defined environment, output connection or random number generator. Functions that build closures, read or write other environment bindings, or register an R function as a finalizer are not on the list.

Such a library that also imports nothing able to set a class creates no classed objects.

#### Libraries that can run R code

Any other library can run R code. Slinker keeps every name of the package's namespace that appears in the library's loaded data, including the names it imports, and treats each as called with unknown arguments. A name counts wherever it appears, even inside a longer string, because compilers can store one name as the end of another.

A name that the library builds while running can be missed. Calling a function that slinker dropped raises an error saying slinker removed it.

The library blocks if it contains the name of a function that finds a package, such as `R_FindNamespace`, `R_GetCCallable`, `asNamespace` or `system.file`, or `pkg::` for the package itself or one it declares. The original package may be absent or another version when the generated package runs.

#### Effects during load

Printing, warnings, random numbers and running R code are effects on the session. They are accepted, except where a Linked load hook calls a library that can cause them. Slinker does not check whether a library's own `R_init_*` function causes them.

### Native effect summaries

Native effect summaries can be supplied with `SLINKER_NATIVE_SUMMARIES` or a library session's `native_summaries` path. Schema `1` distinguishes installed-image audits from Root-source declarations. Installed entries require an exact package name, version, and image fingerprint. A component may be `safe`, `summarized` with deterministic selectors and one-based R callback argument positions, or `unsupported`. A summary replaces the check of the compiled library. A component with neither blocks the build with `UnknownNativeEffects`. The session validates and freezes the manifest once.

```json
{
  "schema": 1,
  "packages": [{
    "package": "fixture",
    "version": "1.0.0",
    "origin": "installed",
    "image_fingerprint": "<installed-image fingerprint>",
    "components": [{
      "component": "fixture",
      "safety": "summarized",
      "routines": [{"selector": "fixture_call", "callback_arguments": [2], "returned_classes": ["fixture_bar"]}]
    }]
  }]
}
```

A library that calls R, or whose classes are not known, may dispatch on any generic, so every unregistered S3 method in the Linked packages whose generic exists is kept. A `safe` component or a `summarized` routine may declare `returned_classes`: every class attribute value that an object it creates or changes can have, including objects nested in its result or passed to a callback. An empty list means none. Leaving the field out means the classes are unknown, so the result of the routine is unknown to a load hook that calls it.

A `safe` component may also declare `session_effects`: names for what its routines can do to the session, such as `["printing"]`. A Linked load hook that calls the component then blocks and names them. Calls from anywhere else are accepted. Leaving the field out declares that there are none.

For a source Root, use `"origin": "root_source"` with `"source_fingerprint"` and a `"target"` object containing `"r_version"`, `"os"`, and `"arch"`; omit `"image_fingerprint"`. The native blocker reports these values, and `SourcePackageSnapshot::fingerprint()` exposes the source key. This declaration asserts the callback contract for every native build of that exact frozen source on that target, including configure-generated code and external build inputs. It is bound to the current invocation's staged Root identity and never applies to an installed Linked dependency. Analysis does not infer native safety from source text. Use an installed-image audit when the contract only holds for one particular build.

## Unproven behavior

A function passed to `do.call`, `match.fun`, `lapply`, `sapply`, `vapply`, `mapply`, `Map`, `Filter`, `Reduce`, `Find`, `Position`, `Negate`, `apply`, `eapply`, `tapply`, `outer` or `sweep` must be known on every path: a function literal, a name or `pkg::name` that resolves to a function, a string constant, or a declared callable/string domain. A name may reach the call through assignments, `if`/`else` and `{ }`. A parameter counts as known when it is never reassigned and every caller of a function slinker can fully see passes a function, directly or through its own parameter. The same holds for a function defined inside another one, when it is only ever called by name there and each call passes a function literal, `pkg::name` or a function from the namespace. A parameter that is never reassigned is also known where the code has tested it with base `is.function` or `is.primitive`: in the branch of an `if` that the test selects, after `&&` or `||`, after `stopifnot`, and after an `if` whose branch ends in base `stop` or `return`. A test through another package's checker does not count. `eval`, `get`, `match.fun`, `do.call`, `::` and similar functions block when used as values, because their later calls cannot be seen. A function that uses `pkg::name` blocks if it or its package defines its own `::`. `as.function`, `body<-` and `formals<-` block. A name given as text to `formals`, `body`, `args`, `methods::existsFunction`, `methods::getFunction`, `registerS3method` or `.S3method` follows the same rule: a literal string keeps the function it names, and a computed name blocks. `stats::as.formula` and `stats::reformulate` block because they can turn text into code. `sys.function` with a frame argument blocks because it can call the caller with arguments no visible call passes. `do.call` blocks when its argument list visibly builds code slinker cannot read, unless `quote = TRUE`: code with a computed name, as in `list(call(name, 1))`, `substitute()` in a function with parameters, a call to a function held in a parameter or local variable, as in `list(quote(f(1)))`, or code that names a function whose calls need checking, as in `list(quote(get("g")))`; code that reaches it through a variable is not checked. Passing a string through local assignments, helper calls, recursion, or string operations does not establish its target. Computed namespace names also require explicit declarations; analysis does not execute helpers to infer them. Runtime `environment<-`, `list2env`, and `reg.finalizer` operations block because this static profile does not establish their construction or callback effects.

Closure attributes are retained through serialized payloads. A namespace-enclosed closure with attributes is never regenerated from its body alone. The Root's `.onLoad` still requires relocatable source; an attributed hook blocks. Root names defined, imported, or declared by lifecycle code as `.slinker_runtime` or `.slinker_original_on_load` block before publication because those names belong to generated support.

Target R checks deparsed defaults against the installed function's actual formals. The pair of parentheses that `deparse()` adds around a called call, as in `f(1)(2)(3)`, is left out, so the source parses to the installed code. Source references are not differences. A function whose default holds plain data that its source cannot keep, meaning vectors and lists of them with no attributes except names, is carried as a serialized object. So is a function whose deparsed body differs from the installed one, such as a body with an attributed value embedded in it. Both block if they also need a rewrite. Any other default that cannot be represented faithfully blocks, including attributed values, code and environments held as values. A function with source references that needs a rewrite loses them; any other keeps them.

Root and Linked namespace objects hidden in retained payloads block without an established consumer. A retained closure's foreign namespace enclosure instead creates an activation obligation, and its lexical references retain the bindings they require. External namespace references remain installed requirements.

Repeated predicates do not establish binding or assignment. S3 dispatch can change a comparison result, and a called function can mutate a guard binding through its evaluation environment. Analysis retains the possible namespace fallback instead of correlating conditions or inferring exhaustiveness from membership tests.

A call skips a value that shares the name of a base function, as R does: after `cat <- NULL`, `cat("x")` runs base `cat()`. This holds for a value stored in the namespace or in a private environment. The call blocks if the package, or anything linked with it, can store something under that name while it runs, through `<<-`, `assign()`, `ns$name <- f` or similar, because it might then be a function. It also blocks if the value is imported from another package. A parameter, loop variable or local variable that may hold a value counts as possibly falling through to the base function.

Analysis indexes the original source without erasing `quote` or `bquote`. Base `eval` and `eval.parent` block because their executable code and environment are not established by the target frontend. A replacement such as `class(x) <- value` counts as assigning `x`. When a local variable has the same name as a function or value the package defines or imports, slinker always keeps that function or value. The local may be removed or changed while the program runs, also through `parent.frame()`, `environment()` or a function the user passes in, and a later use of the name then finds what the original finds. `rm()` of names computed at run time from the function's own frame blocks, and so does assigning or modifying `.Class` or `.Generic` in a method that calls `NextMethod()`. The supported `evalq` form uses its calling frame; an explicit unproved environment blocks. A package may change the variables of a call through `environment(f)` when `f` is a function that call returned, alone or as a named member of a list. The variable must only be passed on untouched, or must only ever be assigned `NULL`, numbers, arithmetic, part of itself or the result of a few base functions such as `vector()`, `rep()` and `.Call()`, and never be run. `<<-` to a name that neither the namespace, its imports nor any Linked package has writes past the namespace, as in R; it blocks if a Linked package has that name. A locally defined function named `eval` remains an ordinary lexical call. Shadowed control forms block, and dispatchable `&` does not establish a short-circuit guard.

`lapply()`, `do.call()`, `match.fun()` and the other functions that accept a function's name block when they get a local variable that slinker sees other code write, because the variable could then hold the name of a function slinker removed. Slinker sees a write through `$<-`, `[[<-`, `assign()`, `delayedAssign()`, `makeActiveBinding()` or `rm()` when it knows both the frame and the name:

- the frame comes from `environment()`, `parent.frame()` or `sys.frame(-1)`, and is followed through local names, lists, base functions, and the arguments and results of functions slinker identifies;
- the name is a constant, in the write itself or in a call that passes it to the function that writes.

Otherwise slinker assumes that the write does not replace a local function with the name of a function it removed. This covers a computed name, `parent.frame(2)`, and a frame that is stored or given to an External function, a function from the user or one slinker cannot identify. The result can then differ:

```r
hidden <- function(x) "package"
run <- function(change) {
  worker <- function(x) "local"
  change(environment())
  lapply(1, worker)[[1]]
}
run(function(frame) frame$worker <- "hidden")
```

The original returns `"package"`. In the generated package, `hidden` was removed as unused, so the call stops with "`pkg::hidden` was removed by slinker because the build never reached it". Replacing `worker` with a function, or removing it, works as in the original. An unknown write to a namespace or to the global environment is not assumed away.

Code the package quotes with `quote()`, `bquote()` or `substitute()`, or names with a constant in `call("name")`, `as.name("name")` or `as.symbol("name")`, keeps the package's functions it names. Names computed at runtime do not, and reaching a dropped function raises an error saying slinker removed it. Quoted `pkg::name` blocks when `pkg` is Linked, because evaluating it would need the original package.

A generated package works in any R session, with each Linked dependency absent, installed or already loaded. Only linking itself expects a clean session.

A Linked package loads when the original would load it. One that the Root imports in `NAMESPACE`, directly or through another package, loads with the Root. One that is only used as `dep::f`, or through `requireNamespace()`, `loadNamespace()` or `asNamespace()`, loads the first time such code runs. Loading registers its S3 methods, loads the packages it imports and runs its `.onLoad`. If the hook fails, the call raises R's error, the methods stay registered, and the next use tries again. While the hook runs, `dep::f` raises an error, because R sets the exports after the hook. If an object stored at installation refers to a package's namespace, that package loads together with the package that stores the object. This blocks if the package has a load hook, or imports an External package, that would otherwise load later.

A Linked `.onLoad` may run when the generated package loads. It may read options, environment variables and the working directory, and it sees their values at that moment. If the original dependency was already loaded and one of them changed since, the Linked copy uses the new value, as a fresh load would. For example, here picks its project folder when it loads, so a Linked copy can pick a different folder from a copy loaded before `setwd()`. Namespace-local initialization remains executable.

Slinker follows a Linked `.onLoad` call by call, without running it. It starts from the hook's arguments, constants and the package's own stored objects, and passes each call the values it really gets. It reads the R code of base R, of Linked packages and of External packages, and what is known about their compiled code. A function that is only stored is not run, and a default argument counts only if something reads it. A stored value is known until something may have changed it. An S3 method counts if an object of its class can reach a call of its generic.

Constant calls to some base functions are answered by the target R while linking. These are the functions R's own compiler evaluates ahead of time (`compiler:::foldFuns`) and a short reviewed list. The arguments must be plain values, and text must be ASCII. A constant call that warns is reported as an effect.

What slinker cannot know can go either way, and both ways are followed: environment variables, files, the terminal, the clock, the working directory and the versions of other packages. Options are the exception. Slinker assumes that the user has not set any, so `getOption("name", default)` gives the default, and an option that R sets itself has R's value. An option that the hook sets has the value it was given. If a user does set one, the hook still does what the original does, because the code behind the option is kept in the package.

A hook blocks when the trace reaches an effect on the session that slinker does not reproduce, or a call that it cannot follow. Such effects include changing an environment variable or the working directory, setting an option not declared with `--private-option`, printing, warning, starting a process, using random numbers, attaching packages, writing files, adding a task callback and assigning into `globalenv()`. An effect on a path that always ends in an error does not count if nothing in the loading code catches that error, but `on.exit()` and `finally` code does. Each function is traced once for each set of inputs, so every trace ends. A value that keeps growing, such as text built in a loop, becomes unknown, and blocks only where the code uses it in a way that matters. A function can be declared [`idempotent()`](declarations.md#idempotent) if repeating its effects changes nothing.

Slinker does not trace a call whose function never returns, when nothing that is running could catch its error. Loading the package fails there, as it does in the original. A function never returns when every path through its code reaches `stop()` or another such function, and it has no `return()` of its own. Before relying on this, slinker reads all the code the function can reach: every function it names, including one passed as a value, and the names in compiled code. If any of that code can make another function's call return, as `delayedAssign("x", return(1), eval.env = frame)` can, the call is traced in full. Slinker assumes that code it cannot see this way does not do so. That covers a function reached without its name, such as an S3 method or one stored in a list, a function that replaced a package's own while loading, and a name that compiled code builds while running.

Linked resource selectors must stay relative to their owning package. Absolute paths, parent-directory components, and NUL bytes fail analysis with `UnsupportedResourcePath`. The checked `ResourcePath` type also validates serialized selectors before the provider or IR can use them.

Linked `system.file()` calls require literal unnamed path components and an omitted or literal logical `mustWork`. An explicit `lib.loc`, other named arguments, duplicate arguments, or computed path or `mustWork` arguments block analysis: replacing those calls could discard evaluation or change their library lookup. A proven absent resource with `mustWork = FALSE` (including the default) becomes the empty string in the IR, so a later real installation cannot change its result. An absent resource with `mustWork = TRUE` blocks analysis.

Anything slinker cannot prove blocks the build; there is no mode that accepts a heuristic instead. In particular these block:

- native code that may call R, unless an audited native summary covers it (the blocker names the exact package, version, and image fingerprint to audit);
- a free name bound nowhere, when retained code can bind names at run time (`assign`, `delayedAssign`, or `makeActiveBinding` of that or a computed name, `list2env`, `environment<-`, `<<-` from an unknown enclosure, or a `useDynLib(.registration = TRUE)` component whose routines the worker could not read). Otherwise the name continues through the same global environment and search path as in the original and is accepted;
- a dynamic namespace or package name passed to `getExportedValue`, `getNamespace`, `loadNamespace`, `packageDescription` and similar queries, and to `asNamespace`, `requireNamespace`, `isNamespaceLoaded` or `packageVersion` beyond the uses described above;
- reachable `requireNamespace()` of an unselected `Suggests` package, and code guarded by whether one is installed or loaded, whose answer would otherwise be frozen or pruned by the build;
- `get`/`get0`/`exists` with a computed name or environment, `mget` without literal names, or a function argument that is not known on every path;
- `system.file(package = x)` with a computed `x` while a package is Linked, unless `x` is a formal of a root-internal function that defaults to a string constant, is never rebound, and no call, base `lapply`/`sapply`/`vapply`/`Map`/`Filter`/`Reduce` application, or other retention of that function can supply it;
- `NextMethod()` outside a known method set.

A [declaration](declarations.md) can supply the missing fact where the code is the author's own.

## Residual divergences

The private copies still share session-wide registries that are not keyed by package name, so these divergences remain and are not detected. They are the only allowed exceptions to installation independence.

- S3 methods live in one table per generic, keyed by class. A method a Linked package registers on another package's generic (`format.cli_ansi_string` on base `format`) is found first by dispatch from Linked code, but dispatch started elsewhere (console printing, another package) can reach the real package's method when a different real version is also loaded. Methods registered on a Linked generic are seen only through the private copy of that generic.
- C callables (`R_RegisterCCallable("cli", ...)`) are keyed by a string in compiled code; a loaded C consumer can receive either copy's function.
- S4 class tables. An External function can ask which S4 class an S3 object belongs to, for example with `is(x, "data.frame")`. If only a Linked package registered that S3 class, with `setOldClass()`, the answer can differ. Calls in Root or Linked code are blocked (see [S4](#s4)).
- Serializing an object that references a Linked namespace writes the original name, as the original does; reading it back (`readRDS`, callr or future workers) resolves the real package, and without it R silently substitutes `.GlobalEnv` for that namespace.
- A package name handed to other External code (anything but the rlang queries above) is resolved by that code against the real installation.

A generated package also differs from the original in these ways, which slinker does not detect either:

- Unloading and reloading the Root starts its Linked packages again: their state is reset and their load hooks run again. In the original, a dependency stays loaded and keeps its state. The same happens when loading the Root fails and is tried again.
- A hook a user sets for a Linked package, as in `setHook(packageEvent("dep", "onLoad"), f)`, never runs for the Linked copy.
- R's warning that one import replaces another ("replacing previous import") does not appear for a Linked package. The import that wins is the same.
- A warning that R raises itself in a Linked load hook, as `as.integer("a")` does, appears again if the real dependency was already loaded. So does the error message that `try()` prints there. Only hooks that call a function such as `warning()` block.
- Code that reaches `do.call()` through a variable is not checked, so code that inspects its own call can behave differently.
