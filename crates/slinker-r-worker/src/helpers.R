invisible(loadNamespace("tools", lib.loc = R.home("library")))

.slinker_namespace_state <- local({
  state <- new.env(parent = emptyenv())
  state$missing <- NULL
  resolver <- compiler::cmpfun(function(name, where) {
    namespace <- .Internal(getRegisteredNamespace(name))
    if (!is.null(namespace)) return(namespace)
    state$missing <- name[[1L]]
    stop(sprintf("inspection requires namespace image %s", name[[1L]]), call. = FALSE)
  })
  forbidden_load <- compiler::cmpfun(function(...) {
    stop("loadNamespace is forbidden during installed-image inspection", call. = FALSE)
  })
  unlockBinding("..getNamespace", baseenv())
  assign("..getNamespace", resolver, envir = baseenv())
  lockBinding("..getNamespace", baseenv())
  unlockBinding("loadNamespace", baseenv())
  assign("loadNamespace", forbidden_load, envir = baseenv())
  lockBinding("loadNamespace", baseenv())
  function(reset) {
    missing <- state$missing
    if (reset) state$missing <- NULL
    missing
  }
})

.slinker_package_context <- function(root, package) {
  root <- normalizePath(root, winslash = "/", mustWork = TRUE)
  required <- file.path(
    root,
    c("DESCRIPTION", "Meta/nsInfo.rds", "Meta/package.rds")
  )
  if (!all(file.exists(required))) {
    stop(
      sprintf("installed package metadata missing under %s", root),
      call. = FALSE
    )
  }

  version <- unname(readRDS(file.path(
    root,
    "Meta",
    "package.rds"
  ))$DESCRIPTION[["Version"]])
  image_env <- new.env(hash = TRUE, parent = .BaseNamespaceEnv)
  info <- new.env(hash = TRUE, parent = baseenv())
  info$spec <- c(name = package, version = version)
  assign(".__NAMESPACE__.", info, envir = image_env)
  registered <- is.null(.getNamespace(package))
  complete <- FALSE
  if (registered) {
    .Internal(registerNamespace(package, image_env))
  }
  on.exit({
    if (registered && !complete) .Internal(unregisterNamespace(package))
  }, add = TRUE)
  code_db <- file.path(root, "R", package)
  has_code <- dir.exists(file.path(root, "R"))
  if (
    has_code && (!file.exists(paste0(code_db, ".rdx")) ||
      !file.exists(paste0(code_db, ".rdb")))
  ) {
    stop(
      sprintf("installed R lazy-load database missing for %s", package),
      call. = FALSE
    )
  }
  load_database <- function(database) {
    loaded <- NULL
    install <- function(db) {
      db$envhook <- .slinker_load_source_records(db)
      loaded <<- list(
        environments = db$envenv,
        keys = db$vals,
        file = db$datafile,
        compressed = db$compressed,
        hook = db$envhook
      )
      .Internal(makeLazy(
        db$vars,
        db$vals,
        quote(lazyLoadDBfetch(key, datafile, compressed, envhook)),
        db,
        image_env
      ))
    }
    base:::lazyLoadDBexec(database, install)
    loaded
  }
  code_database <- if (has_code) {
    load_database(code_db)
  } else {
    list(environments = new.env(hash = TRUE, parent = emptyenv()))
  }
  lazy_environments <- list(code = code_database$environments)
  assign(
    ".__NAMESPACE__.",
    get(".__NAMESPACE__.", envir = image_env),
    envir = image_env
  )

  before <- ls(image_env, all.names = TRUE)
  sysdata_db <- file.path(root, "R", "sysdata")
  if (
    file.exists(paste0(sysdata_db, ".rdx")) &&
      file.exists(paste0(sysdata_db, ".rdb"))
  ) {
    lazy_environments$sysdata <- load_database(sysdata_db)$environments
    sysdata_names <- setdiff(ls(image_env, all.names = TRUE), before)
  } else {
    sysdata_names <- character()
  }

  data_directory <- file.path(root, "data")
  data_index <- file.path(data_directory, "Rdata.rds")
  data_sets <- if (file.exists(data_index)) {
    lapply(readRDS(data_index), as.character)
  } else {
    list()
  }
  data_files <- length(setdiff(
    list.files(data_directory, all.files = TRUE, no.. = TRUE),
    c("Rdata.rdb", "Rdata.rdx", "Rdata.rds")
  )) >
    0L

  complete <- TRUE
  list(
    package = package,
    root = root,
    version = version,
    ns_info = readRDS(file.path(root, "Meta", "nsInfo.rds")),
    image_env = image_env,
    lazy_environments = lazy_environments,
    code_database = code_database,
    binding_names = sort(setdiff(
      ls(image_env, all.names = TRUE),
      c(".__NAMESPACE__.", ".__S3MethodsTable__.", ".packageName")
    )),
    sysdata_names = sort(sysdata_names),
    data_sets = data_sets[sort(names(data_sets))],
    data_files = data_files
  )
}

.slinker_native_libraries <- new.env(hash = TRUE, parent = emptyenv())

.slinker_native_library <- function(root, name) {
  key <- paste(root, name, sep = "\n")
  if (is.null(.slinker_native_libraries[[key]])) {
    .slinker_load_dependency_libraries(root)
    .slinker_native_libraries[[key]] <- .slinker_read_native_library(root, name)
  }
  .slinker_native_libraries[[key]]
}

# A DLL whose static initializers call into a package that is not loaded yet
# raises an R error inside LoadLibrary, which leaves the Windows loader lock held.
.slinker_load_dependency_libraries <- function(root) {
  if (isTRUE(.slinker_native_libraries[[root]])) {
    return(invisible())
  }
  .slinker_native_libraries[[root]] <- TRUE
  description <- read.dcf(
    file.path(root, "DESCRIPTION"),
    fields = c("Depends", "Imports")
  )
  fields <- description[!is.na(description)]
  dependencies <- trimws(sub("\\(.*", "", unlist(strsplit(fields, ","))))
  for (dependency in setdiff(dependencies, c("", "R"))) {
    candidates <- file.path(.libPaths(), dependency)
    installed <- candidates[file.exists(file.path(candidates, "Meta", "nsInfo.rds"))]
    if (length(installed)) {
      found <- installed[[1L]]
      for (library in readRDS(file.path(found, "Meta", "nsInfo.rds"))$dynlibs) {
        .slinker_native_library(found, library)
      }
      .slinker_load_dependency_libraries(found)
    }
  }
}

.slinker_read_native_library <- function(root, name) {
  library <- paste(
    c(
      "libs",
      if (nzchar(.Platform$r_arch)) .Platform$r_arch,
      paste0(name, .Platform$dynlib.ext)
    ),
    collapse = "/"
  )
  interfaces <- c(
    c = ".C",
    call = ".Call",
    fortran = ".Fortran",
    external = ".External"
  )
  if (!file.exists(file.path(root, library))) {
    return(list(library = character()))
  }
  tryCatch(
    {
      dll <- dyn.load(file.path(root, library), local = TRUE)
      registered <- getDLLRegisteredRoutines(dll)
      list(
        library = library,
        routines = lapply(interfaces, function(interface) {
          lapply(registered[[interface]], function(routine) {
            list(name = routine$name, parameters = routine$numParameters)
          })
        }),
        force_symbols = isTRUE(unclass(dll)$forceSymbols)
      )
    },
    error = function(error) {
      list(library = library, error = conditionMessage(error))
    }
  )
}


.slinker_load_source_records <- function(db) {
  restore <- db$envhook
  compiler::cmpfun(function(name) {
    restored <- restore(name)
    stored <- db$env[[name]]
    if (is.list(stored)) {
      for (field in names(stored$lazyKeys)) {
        assign(field, get(field, envir = restored), envir = restored)
      }
      db$env[[name]] <- stored$eagerKey
    }
    restored
  })
}

.slinker_deparse_code <- function(code) {
  written <- function(code) {
    paste(
      deparse(
        code,
        width.cutoff = 500L,
        control = c("keepInteger", "keepNA", "niceNames")
      ),
      collapse = "\n"
    )
  }
  text <- written(code)
  if (!grepl("[0-9]i|\\)\\(", text)) {
    return(text)
  }
  literals <- character()
  hold <- function(literal) {
    name <- sprintf(".slinker_literal_%d_", length(literals) + 1L)
    literals[[name]] <<- literal
    as.name(name)
  }
  mark <- function(code) {
    if (is.complex(code) && length(code) == 1L) {
      literal <- paste0(deparse(Im(code), control = "digits17"), "i")
      if (!identical(str2lang(literal), code)) {
        return(code)
      }
      return(hold(literal))
    }
    if (is.call(code) && is.call(code[[1L]]) && is.call(code[[1L]][[1L]])) {
      code[[1L]] <- hold(.slinker_deparse_code(code[[1L]]))
    }
    if (is.call(code) || is.pairlist(code)) {
      for (index in seq_along(code)) {
        if (typeof(code[[index]]) %in% c("complex", "language", "pairlist")) {
          code[[index]] <- mark(code[[index]])
        }
      }
    }
    code
  }
  text <- written(mark(code))
  for (name in names(literals)) {
    text <- sub(name, literals[[name]], text, fixed = TRUE)
  }
  text
}

.slinker_deparse_closure <- function(name, value) {
  definition <- as.call(list(as.name("function"), formals(value), body(value)))
  .slinker_deparse_code(call("<-", as.name(name), definition))
}

.slinker_exact_code <- function(code) {
  text <- .slinker_deparse_code(code)
  parsed <- tryCatch(str2lang(text), error = function(error) NULL)
  if (identical(parsed, code)) text
}

.slinker_is_ascii <- function(strings) {
  strings <- strings[!is.na(strings)]
  all(as.integer(unlist(lapply(strings, charToRaw))) < 128L)
}

.slinker_primitive_name <- function(value) str2lang(deparse(value))[[2L]]

.slinker_evaluate <- function(name, internal, arguments, names, missing) {
  arguments[missing] <- list(quote(expr = ))
  if (any(nzchar(names))) {
    names(arguments) <- names
  }
  call <- if (internal) {
    as.call(list(as.name(".Internal"), as.call(c(list(as.name(name)), arguments))))
  } else {
    as.call(c(list(get(name, envir = baseenv())), arguments))
  }
  tryCatch(
    list(eval(call, baseenv())),
    warning = function(condition) "warning",
    error = function(condition) "error"
  )
}

.slinker_normalize_source <- function(source) {
  expressions <- parse(text = source, keep.source = FALSE)
  paste(
    vapply(expressions, .slinker_deparse_code, character(1L), USE.NAMES = FALSE),
    collapse = "\n"
  )
}

.slinker_verify_relocation <- function(
  original,
  rewritten,
  starts,
  ends,
  replacements,
  appended_names,
  appended_values
) {
  fail <- function(...) stop(paste0(...), call. = FALSE)
  parse_tree <- function(text) as.list(parse(text = text, keep.source = FALSE))
  parse_one <- function(text, role) {
    tree <- parse_tree(text)
    if (length(tree) != 1L) {
      fail(role, " is not exactly one R expression: ", text)
    }
    tree
  }
  original <- enc2utf8(original)
  bytes <- charToRaw(original)
  starts <- as.integer(starts)
  ends <- as.integer(ends)
  count <- length(starts)
  if (
    length(ends) != count ||
      length(replacements) != count ||
      length(appended_names) != count ||
      length(appended_values) != count
  ) {
    fail("relocation site fields have different lengths")
  }
  if (
    anyNA(starts) ||
      anyNA(ends) ||
      any(starts < 0L) ||
      any(ends <= starts) ||
      any(ends > length(bytes))
  ) {
    fail("relocation site ranges lie outside the original code")
  }
  ordered <- order(starts)
  if (count > 1L && any(starts[ordered][-1L] < ends[ordered][-count])) {
    fail("relocation sites overlap")
  }
  slice <- function(from, to) {
    if (to < from) {
      return("")
    }
    text <- rawToChar(bytes[from:to])
    Encoding(text) <- "UTF-8"
    text
  }
  prefix <- ".slinker_site_"
  while (grepl(prefix, original, fixed = TRUE)) {
    prefix <- paste0(prefix, "_")
  }
  placeholders <- paste0(prefix, seq_len(count))
  pieces <- character()
  cursor <- 1L
  for (site in ordered) {
    pieces <- c(pieces, slice(cursor, starts[[site]]), placeholders[[site]])
    cursor <- ends[[site]] + 1L
  }
  template <- paste(c(pieces, slice(cursor, length(bytes))), collapse = "")
  original_sites <- lapply(seq_len(count), function(site) {
    parse_one(slice(starts[[site]] + 1L, ends[[site]]), "relocation site")
  })
  replacement_sites <- lapply(seq_len(count), function(site) {
    parse_one(replacements[[site]], "relocation replacement")
  })
  appended <- lapply(seq_len(count), function(site) {
    if (!nzchar(appended_names[[site]])) {
      return(NULL)
    }
    argument <- parse_one(appended_values[[site]], "appended argument")
    names(argument) <- appended_names[[site]]
    argument
  })

  substitute_sites <- function(tree, values, appended) {
    seen <- integer(count)
    rebuild <- function(items, kind) {
      labels <- names(items)
      out <- list()
      for (i in seq_along(items)) {
        label <- if (is.null(labels)) "" else labels[[i]]
        site <- if (is.symbol(items[[i]])) {
          match(as.character(items[[i]]), placeholders, nomatch = 0L)
        } else {
          0L
        }
        if (site > 0L) {
          seen[[site]] <<- seen[[site]] + 1L
          out <- c(out, `names<-`(values[[site]], label))
          if (!is.null(appended[[site]])) {
            if (kind != "call" || i == 1L) {
              fail("relocation site ", site, " is not an argument of a call")
            }
            out <- c(out, appended[[site]])
          }
        } else if (is.call(items[[i]])) {
          out <- c(
            out,
            `names<-`(list(rebuild(as.list(items[[i]]), "call")), label)
          )
        } else if (is.pairlist(items[[i]]) && length(items[[i]])) {
          out <- c(
            out,
            `names<-`(list(rebuild(as.list(items[[i]]), "pairlist")), label)
          )
        } else {
          out <- c(out, items[i])
        }
      }
      if (all(names(out) == "")) {
        names(out) <- NULL
      }
      switch(
        kind,
        call = as.call(out),
        pairlist = as.pairlist(out),
        expression = out
      )
    }
    rebuilt <- rebuild(tree, "expression")
    if (any(seen != 1L)) {
      fail(
        "relocation site ",
        which(seen != 1L)[[1L]],
        " is not one whole expression of the original code"
      )
    }
    rebuilt
  }

  template_tree <- parse_tree(template)
  restored <- substitute_sites(
    template_tree,
    original_sites,
    vector("list", count)
  )
  if (!identical(restored, parse_tree(original))) {
    fail("relocation sites are not whole expressions of the original code")
  }
  expected <- substitute_sites(template_tree, replacement_sites, appended)
  if (!identical(parse_tree(rewritten), expected)) {
    fail(
      "rewritten code differs from the original code with its planned replacements"
    )
  }
  TRUE
}

.slinker_closure_home <- function(image, root, kinds, names) {
  if (!length(root)) {
    return(image)
  }
  value <- get(root, envir = image, inherits = FALSE)
  for (index in seq_along(kinds)) {
    value <- switch(
      kinds[[index]],
      environment = if (is.function(value)) environment(value) else value,
      parent = parent.env(value),
      binding = .slinker_binding_value(value, names[[index]])
    )
  }
  if (!is.environment(value)) {
    stop("payload closure home is not an environment", call. = FALSE)
  }
  value
}

.slinker_binding_value <- function(environment, name) {
  if (bindingIsActive(name, environment)) {
    stop(sprintf("payload path crosses active binding %s", name), call. = FALSE)
  }
  get(name, envir = environment, inherits = FALSE)
}

.slinker_closure_at <- function(home, binding) {
  closure <- .slinker_binding_value(home, binding)
  if (typeof(closure) != "closure") {
    stop(sprintf("payload binding %s is not a closure", binding), call. = FALSE)
  }
  closure
}

.slinker_patch_closure <- function(home, binding, old, source) {
  expression <- parse(text = source, keep.source = FALSE)
  if (
    length(expression) != 1L ||
      !is.call(expression[[1L]]) ||
      !identical(expression[[1L]][[1L]], as.name("function"))
  ) {
    stop("rewritten payload closure source is not a function", call. = FALSE)
  }
  definition <- expression[[1L]]
  new <- as.function(
    c(as.list(definition[[2L]]), list(definition[[3L]])),
    envir = environment(old)
  )
  attributes(new) <- attributes(old)
  attr(new, "srcref") <- NULL
  locked <- bindingIsLocked(binding, home)
  if (locked) {
    unlockBinding(binding, home)
  }
  assign(binding, new, envir = home)
  if (locked) {
    lockBinding(binding, home)
  }
  invisible(NULL)
}

.slinker_payloads <- function(images, packages, registered, sources, names) {
  for (index in seq_along(images)) {
    if (!identical(.getNamespace(packages[[index]]), images[[index]])) {
      stop(
        sprintf(
          "namespace %s is not registered as its installed image",
          packages[[index]]
        ),
        call. = FALSE
      )
    }
  }
  infos <- lapply(images, function(image) {
    get(".__NAMESPACE__.", envir = image, inherits = FALSE)
  })
  rename <- function(info, name) info$spec[["name"]] <- name
  on.exit(Map(rename, infos, packages), add = TRUE)
  Map(rename, infos, registered)
  Map(.slinker_bundle, sources, names)
}

.slinker_bundle <- function(image_env, names) {
  active <- vapply(names, bindingIsActive, logical(1L), env = image_env)
  if (any(active)) {
    stop(
      sprintf(
        "active binding %s cannot be serialized without execution",
        names[active][[1L]]
      ),
      call. = FALSE
    )
  }
  bundle <- .slinker_serialize(mget(names, envir = image_env, inherits = FALSE))
  bundle$namespaces <- .slinker_serialized_namespaces(bundle$bytes)
  bundle
}

.slinker_serialize <- function(value) {
  references <- vector("list", 64L)
  count <- 0L
  record <- function(object) {
    count <<- count + 1L
    if (count > length(references)) {
      length(references) <<- 2L * length(references)
    }
    references[[count]] <<- object
    NULL
  }
  bytes <- serialize(value, NULL, version = 3L, refhook = record)
  list(bytes = bytes, references = references[seq_len(count)])
}

.slinker_serialized_namespaces <- function(bytes) {
  found <- character()
  original <- get("..getNamespace", envir = baseenv(), inherits = FALSE)
  # unserialize() resolves each namespace reference through base's ..getNamespace; a recorder
  # compiled in advance avoids JIT compilation inside unserialize(), which fails.
  recorder <- compiler::cmpfun(function(name, where) {
    found <<- c(found, name[[1L]])
    emptyenv()
  })
  unlockBinding("..getNamespace", baseenv())
  on.exit(
    {
      assign("..getNamespace", original, envir = baseenv())
      lockBinding("..getNamespace", baseenv())
    },
    add = TRUE
  )
  assign("..getNamespace", recorder, envir = baseenv())
  unserialize(bytes)
  unique(found)
}

.slinker_s3_groups <- list(
  Math = c(
    "abs",
    "sign",
    "sqrt",
    "floor",
    "ceiling",
    "trunc",
    "round",
    "signif",
    "exp",
    "log",
    "expm1",
    "log1p",
    "cos",
    "sin",
    "tan",
    "cospi",
    "sinpi",
    "tanpi",
    "acos",
    "asin",
    "atan",
    "cosh",
    "sinh",
    "tanh",
    "acosh",
    "asinh",
    "atanh",
    "lgamma",
    "gamma",
    "digamma",
    "trigamma",
    "cumsum",
    "cumprod",
    "cummax",
    "cummin",
    "log2",
    "log10"
  ),
  Ops = c(
    "+",
    "-",
    "*",
    "/",
    "^",
    "%%",
    "%/%",
    "&",
    "|",
    "!",
    "==",
    "!=",
    "<",
    "<=",
    ">=",
    ">"
  ),
  matrixOps = c("%*%", "crossprod", "tcrossprod"),
  Summary = c("all", "any", "sum", "prod", "min", "max", "range"),
  Complex = c("Arg", "Conj", "Im", "Mod", "Re")
)

.slinker_s3_aliases <- list(
  Ops = "chooseOpsMethod",
  anyNA = c("is.na", "length", "[["),
  as.numeric = "as.double",
  crossprod = "crossprod",
  matrixOps = "chooseOpsMethod",
  `names<-` = "as.character",
  seq.int = "seq",
  seq_along = "length",
  tcrossprod = "tcrossprod"
)

.slinker_primitive_bindings <- Filter(
  is.primitive,
  mget(ls(baseenv(), all.names = TRUE), envir = baseenv())
)

.slinker_callable_dispatch <- function(value) {
  if (!is.function(value)) {
    return(list(known = TRUE, generics = character()))
  }
  if (is.primitive(value)) {
    identities <- names(Filter(
      function(candidate) identical(value, candidate),
      .slinker_primitive_bindings
    ))
    if (!length(identities) || any(identities %in% c("UseMethod", "NextMethod"))) {
      return(list(known = FALSE, generics = character()))
    }
    identities <- intersect(
      identities,
      c(tools:::.get_internal_S3_generics(), names(.slinker_s3_aliases))
    )
    groups <- names(Filter(
      function(members) any(identities %in% members),
      .slinker_s3_groups
    ))
    generics <- c(identities, groups)
    aliased <- .slinker_s3_aliases[intersect(generics, names(.slinker_s3_aliases))]
    return(list(known = TRUE, generics = unique(c(generics, unlist(aliased)))))
  }
  list(known = FALSE, generics = character())
}

.slinker_compiler_names <- function() {
  compiler <- asNamespace("compiler")
  unique(c(
    ls(compiler$inlineHandlers, all.names = TRUE),
    compiler$foldFuns,
    compiler$languageFuns,
    compiler$constNames
  ))
}

.slinker_folded_by_the_compiler <- function() {
  folded <- get0("foldFuns", envir = asNamespace("compiler"), inherits = FALSE)
  if (!is.character(folded)) {
    return(character())
  }
  is_primitive <- function(name) is.primitive(get0(name, envir = baseenv(), inherits = FALSE))
  folded[vapply(folded, is_primitive, NA)]
}

.slinker_base_values <- function() {
  names <- ls(baseenv(), all.names = TRUE)
  names[!vapply(
    names, exists, logical(1L),
    envir = baseenv(), mode = "function", inherits = FALSE
  )]
}

.slinker_base_generics <- function() {
  named <- function(code) {
    if (is.call(code) && identical(code[[1L]], quote(UseMethod))) {
      if (length(code) < 2L || !is.character(code[[2L]])) {
        stop("a base function computes the name of its generic", call. = FALSE)
      }
      return(code[[2L]])
    }
    if (!is.call(code)) {
      return(character())
    }
    unlist(lapply(as.list(code), function(part) {
      if (missing(part)) character() else named(part)
    }))
  }
  functions <- Filter(
    function(value) typeof(value) == "closure" && "UseMethod" %in% all.names(body(value)),
    mget(ls(baseenv(), all.names = TRUE), envir = baseenv())
  )
  unique(c(
    unlist(lapply(functions, function(value) named(body(value))), use.names = FALSE),
    tools:::.get_internal_S3_generics(),
    names(.slinker_s3_groups)
  ))
}

.slinker_stored_promise <- function(database, name) {
  key <- database$keys[[name]]
  if (is.null(key)) {
    return(NULL)
  }
  if (!database$compressed %in% 0:1) {
    stop("unsupported compression in the installed code database", call. = FALSE)
  }
  connection <- file(database$file, "rb")
  on.exit(close(connection), add = TRUE)
  seek(connection, key[[1L]])
  stored <- readBin(connection, "raw", key[[2L]])
  if (database$compressed == 1L) {
    stored <- memDecompress(stored[-(1:4)], "gzip")
  }
  integer_at <- function(offset) {
    readBin(stored[offset + 1:4], "integer", endian = "big")
  }
  if (!identical(stored[1:2], charToRaw("X\n"))) {
    stop("unsupported serialization in the installed code database", call. = FALSE)
  }
  header <- if (integer_at(2L) >= 3L) 18L + integer_at(14L) else 14L
  promise_type <- 5L
  if (bitwAnd(integer_at(header), 255L) != promise_type) {
    return(NULL)
  }
  # R refuses to unserialize a promise. A pairlist node has the same layout and
  # holds the environment as its tag and the expression as its tail.
  stored[[header + 4L]] <- as.raw(2L)
  list(unserialize(stored, refhook = database$hook))
}

.slinker_delayed_function <- function(expression, environment) {
  as.function(list(expression), envir = environment)
}

.slinker_receivers_of_dots <- function(code) {
  if (!is.call(code) || !"..." %in% all.names(code, functions = FALSE)) {
    return(character())
  }
  is_internal <- identical(code[[1L]], quote(.Internal))
  if (is_internal) {
    code <- code[[2L]]
  }
  callee <- code[[1L]]
  parts <- as.list(code)[-1L]
  receives <- any(vapply(parts, identical, logical(1L), quote(...)))
  if (is.call(callee)) {
    parts <- c(callee, parts)
  }
  c(
    if (receives) if (is.name(callee) && !is_internal) as.character(callee) else "",
    unlist(lapply(parts, .slinker_receivers_of_dots))
  )
}

.slinker_exposes_arguments <- function(value, checked = new.env()) {
  if (!is.function(value)) {
    return(FALSE)
  }
  if (is.primitive(value)) {
    dispatch <- .slinker_callable_dispatch(value)
    return(!dispatch$known || length(dispatch$generics) > 0L)
  }
  defaults <- Filter(is.call, as.list(formals(value)))
  code <- as.call(c(quote(`{`), unname(defaults), list(body(value))))
  readers <- c(
    "NextMethod", "UseMethod", "match.call", "standardGeneric", "substitute", "sys.call"
  )
  if (any(readers %in% all.names(code))) {
    return(TRUE)
  }
  if (!"..." %in% names(formals(value))) {
    return(FALSE)
  }
  if (!"..." %in% all.names(code, functions = FALSE)) {
    return(TRUE)
  }
  variables <- c(names(formals(value)), all.names(code, functions = FALSE))
  for (receiver in unique(.slinker_receivers_of_dots(code))) {
    if (!nzchar(receiver) || receiver %in% variables) {
      return(TRUE)
    }
    if (!is.null(checked[[receiver]])) {
      next
    }
    checked[[receiver]] <- TRUE
    found <- get0(receiver, envir = environment(value), mode = "function")
    if (is.null(found) || .slinker_exposes_arguments(found, checked)) {
      return(TRUE)
    }
  }
  FALSE
}

.slinker_observe_callable <- function(environment, name) {
  value <- get(name, envir = environment, inherits = FALSE)
  list(
    dispatch = .slinker_callable_dispatch(value),
    exposes_arguments = .slinker_exposes_arguments(value)
  )
}

.slinker_data_objects <- function(root, objects) {
  environment <- new.env(hash = TRUE, parent = emptyenv())
  base::lazyLoad(file.path(root, "data", "Rdata"), envir = environment,
    filter = function(name) name %in% objects)
  absent <- setdiff(objects, ls(environment, all.names = TRUE))
  if (length(absent)) {
    stop(sprintf("installed lazy-load data lacks: %s", toString(absent)), call. = FALSE)
  }
  environment
}

.slinker_data_library <- function(
  root,
  objects,
  set_names,
  set_lengths,
  set_members
) {
  environment <- .slinker_data_objects(root, objects)
  for (name in objects) {
    force(environment[[name]])
  }
  directory <- tempfile("slinker-data-library")
  dir.create(directory)
  on.exit(unlink(directory, recursive = TRUE), add = TRUE)
  tools:::makeLazyLoadDB(
    environment,
    file.path(directory, "Rdata"),
    compress = TRUE
  )
  sets <- split(
    set_members,
    rep(factor(set_names, levels = set_names), set_lengths)
  )
  saveRDS(sets, file.path(directory, "Rdata.rds"))
  read <- function(extension) {
    path <- file.path(directory, paste0("Rdata.", extension))
    readBin(path, "raw", file.size(path))
  }
  list(rdb = read("rdb"), rdx = read("rdx"), rds = read("rds"))
}
