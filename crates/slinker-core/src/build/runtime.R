namespaces <- new.env(hash = TRUE, parent = emptyenv())
functions <- list()
tables <- list()
kept_accesses <- list()
activations <- list()
.slinker_load <- function(key) {
  namespace <- namespaces[[key]]
  if (is.null(namespace)) {
    activation <- activations[[key]]
    namespace <- .slinker_new_namespace(
      key,
      activation$name,
      activation$version
    )
    assign(key, namespace, envir = namespaces)
    is_loaded <- FALSE
    on.exit({
      .Internal(unregisterNamespace(key))
      if (!is_loaded) {
        rm(list = key, envir = namespaces)
      }
    })
    activation$activate(namespace)
    is_loaded <- TRUE
  }
  namespace
}
.slinker_registered <- function(expression) {
  added <- Filter(
    function(key) is.null(.Internal(getRegisteredNamespace(key))),
    names(namespaces)
  )
  on.exit(
    for (key in added) {
      .Internal(unregisterNamespace(key))
    }
  )
  for (key in added) {
    .Internal(registerNamespace(key, namespaces[[key]]))
  }
  expression
}
.slinker_check_target <- function() {
  actual <- c(
    version = paste0(R.version$major, ".", R.version$minor),
    platform = R.version$os,
    arch = R.version$arch
  )
  if (!identical(unname(actual), unname(.slinker_target))) {
    stop(
      sprintf(
        "slinker target mismatch: expected %s, got %s",
        paste(.slinker_target, collapse = "/"),
        paste(actual, collapse = "/")
      ),
      call. = FALSE
    )
  }
}
.slinker_operator <- function(operator) {
  original <- get(operator, envir = baseenv())
  function(pkg, name) {
    package <- as.character(substitute(pkg))
    binding <- as.character(substitute(name))
    kept <- kept_accesses[[operator]][[package]][[binding]]
    if (!is.null(kept)) {
      return(kept())
    }
    key <- paste0(.slinker_root_package, ":", package)
    if (!is.null(activations[[key]])) {
      .slinker_removed(package, binding)
    }
    do.call(original, list(as.name(package), as.name(binding)))
  }
}
.slinker_removed <- function(package, binding) {
  stop(
    sprintf(
      "`%s::%s` was removed by slinker because the build never reached it",
      package,
      binding
    ),
    call. = FALSE
  )
}
.slinker_new_namespace <- function(key, name, version) {
  imports <- new.env(parent = .BaseNamespaceEnv, hash = TRUE)
  attr(imports, "name") <- paste0("imports:", name)
  if (length(kept_accesses)) {
    assign("::", .slinker_operator("::"), envir = imports)
    assign(":::", .slinker_operator(":::"), envir = imports)
  }
  namespace <- new.env(parent = imports, hash = TRUE)
  info <- new.env(hash = TRUE, parent = baseenv())
  namespace$.__NAMESPACE__. <- info
  namespace$.packageName <- name
  info$spec <- c(name = name, version = version)
  setNamespaceInfo(
    namespace,
    "exports",
    new.env(hash = TRUE, parent = baseenv())
  )
  setNamespaceInfo(namespace, "imports", list(base = TRUE))
  setNamespaceInfo(namespace, "path", "")
  setNamespaceInfo(namespace, "dynlibs", character())
  setNamespaceInfo(namespace, "DLLs", list())
  lazydata <- new.env(hash = TRUE, parent = baseenv())
  attr(lazydata, "name") <- paste0("lazydata:", name)
  setNamespaceInfo(namespace, "lazydata", lazydata)
  setNamespaceInfo(namespace, "S3methods", matrix(NA_character_, 0L, 4L))
  namespace$.__S3MethodsTable__. <- new.env(hash = TRUE, parent = baseenv())
  .Internal(registerNamespace(key, namespace))
  namespace
}
.slinker_load_external <- function(package) {
  path <- getNamespaceInfo(asNamespace(.slinker_root_package), "path")
  libraries <- .libPaths()
  if (!normalizePath(dirname(path), "/") %in% normalizePath(libraries, "/")) {
    libraries <- c(dirname(path), libraries)
  }
  metadata <- file.path(path, "Meta", "package.rds")
  required <- if (file.exists(metadata)) readRDS(metadata)$Imports
  loadNamespace(package, libraries, versionCheck = required[[package]])
}
.slinker_file <- function(...) {
  root <- getNamespaceInfo(.slinker_root_package, "path")
  candidates <- file.path(c(root, file.path(root, "inst")), "slinker", ...)
  present <- candidates[file.exists(candidates)]
  if (length(present) == 0L) {
    stop("slinker file is missing: ", candidates[[1L]])
  }
  present[[1L]]
}
.slinker_lazydata <- function(namespace, package) {
  directory <- .slinker_file("datalib", package, "data")
  lazyLoad(
    file.path(directory, "Rdata"),
    envir = getNamespaceInfo(namespace, "lazydata")
  )
}
.slinker_load_native <- function(
  namespace,
  package,
  component,
  alias,
  library,
  symbols
) {
  path <- .slinker_file("resources", package, library)
  dll <- dyn.load(path, local = TRUE)
  dlls <- getNamespaceInfo(namespace, "DLLs")
  dlls[[component]] <- dll
  setNamespaceInfo(namespace, "DLLs", dlls)
  setNamespaceInfo(
    namespace,
    "dynlibs",
    c(
      getNamespaceInfo(namespace, "dynlibs"),
      structure(component, names = alias)
    )
  )
  for (binding in names(symbols)) {
    assign(
      binding,
      getNativeSymbolInfo(symbols[[binding]], dll, withRegistrationInfo = TRUE),
      envir = namespace
    )
  }
}
.slinker_define <- function(namespace, definitions) {
  for (name in names(definitions)) {
    definition <- definitions[[name]]
    if (is.function(definition)) {
      environment(definition) <- namespace
      assign(name, definition, envir = namespace)
    } else {
      .slinker_delay(namespace, name, definition$expression)
    }
  }
}
.slinker_placeholder <- function(...) NULL
.slinker_expect <- function(namespace, package) {
  table <- tables[[package]]
  imports <- parent.env(namespace)
  arriving <- .slinker_record(namespace, table)
  for (name in arriving[!arriving %in% ls(imports, all.names = TRUE)]) {
    assign(name, .slinker_placeholder, envir = imports)
  }
}
.slinker_import <- function(namespace, package) {
  table <- tables[[package]]
  imports <- parent.env(namespace)
  arriving <- .slinker_record(namespace, table)
  for (name in arriving[arriving %in% ls(imports, all.names = TRUE)]) {
    if (identical(imports[[name]], .slinker_placeholder)) {
      rm(list = name, envir = imports)
    }
  }
  for (source in names(table$direct)) {
    from <- namespaces[[source]]
    if (is.null(from)) {
      from <- asNamespace(source)
    }
    locals <- table$direct[[source]]
    .Internal(importIntoEnv(imports, names(locals), from, unname(locals)))
  }
  for (source in names(table$exported)) {
    locals <- table$exported[[source]]
    importIntoEnv(
      imports,
      names(locals),
      asNamespace(source),
      unname(locals)
    )
  }
  for (name in names(table$removed)) {
    .slinker_stub(
      imports,
      name,
      table$removed[[name]][[1L]],
      table$removed[[name]][[2L]]
    )
  }
}
.slinker_record <- function(namespace, table) {
  arriving <- c(
    unlist(lapply(unname(c(table$direct, table$exported)), names)),
    names(table$removed),
    table$stored
  )
  homeless <- c(table$declared, arriving)
  homeless <- structure(character(length(homeless)), names = homeless)
  setNamespaceInfo(
    namespace,
    "imports",
    c(list(base = TRUE), table$records, list(base = homeless))
  )
  arriving
}
.slinker_delayed <- function(expression) {
  list(expression = expression)
}
.slinker_delay <- function(namespace, name, expression) {
  do.call(delayedAssign, list(name, body(expression), namespace, namespace))
}
.slinker_populate <- function(namespace, package, external) {
  for (dependency in external) {
    loadNamespace(dependency)
  }
  bundle <- .slinker_file("payload", paste0(package, ".rds"))
  table <- tables[[package]]
  values <- readRDS(bundle)[c(table$stored, table$sysdata)]
  invisible(list2env(values, envir = namespace))
}
.slinker_stub <- function(envir, name, package, binding) {
  force(package)
  force(binding)
  makeActiveBinding(
    name,
    function(value) {
      .slinker_removed(package, binding)
    },
    envir
  )
}
.slinker_register_s3 <- function(namespace, s3, s3_info) {
  registerS3methods(s3, unname(getNamespaceName(namespace)), namespace)
  setNamespaceInfo(namespace, "S3methods", s3_info)
}
.slinker_activate <- function(
  namespace,
  exports,
  s3,
  s3_info,
  removed,
  on_load
) {
  name <- unname(getNamespaceName(namespace))
  if (nrow(s3)) {
    .slinker_register_s3(namespace, s3, s3_info)
  }
  if (on_load) {
    fun <- get(".onLoad", envir = namespace, inherits = FALSE)
    libname <- ""
    pkgname <- name
    result <- tryCatch(fun(libname, pkgname), error = identity)
    if (inherits(result, "error")) {
      stop(
        gettextf(
          "%s failed in %s() for '%s', details:\n  call: %s\n  error: %s",
          ".onLoad",
          "loadNamespace",
          name,
          deparse(conditionCall(result))[1L],
          conditionMessage(result),
          domain = "R-base"
        ),
        call. = FALSE
      )
    }
  }
  for (binding in removed[
    !vapply(removed, exists, logical(1), envir = namespace, inherits = FALSE)
  ]) {
    .slinker_stub(namespace, binding, name, binding)
  }
  if (length(exports)) {
    namespaceExport(namespace, exports)
  }
  lockEnvironment(namespace, TRUE)
  lockEnvironment(parent.env(namespace), TRUE)
  invisible(namespace)
}
