function(package, libraries, removed, record) {
  .libPaths(libraries, include.site = FALSE)
  imports <- getNamespaceImports(package)
  imports <- imports[names(imports) %in% removed]
  imported <- setNames(
    rep(names(imports), lengths(imports)),
    unlist(lapply(imports, names), use.names = FALSE)
  )
  kept <- c(getNamespaceExports(package), ls(asNamespace(package), all.names = TRUE))
  imported <- imported[!names(imported) %in% kept]
  naming <- c(
    "library", "require", "requireNamespace", "loadNamespace", "attachNamespace",
    "asNamespace", "getNamespace", "getFromNamespace", "packageVersion",
    "skip_if_not_installed", "local_mocked_bindings", "with_mocked_bindings"
  )
  called <- function(call) {
    head <- call[[1L]]
    if (is.call(head) && as.character(head[[1L]])[[1L]] %in% c("::", ":::")) head <- head[[3L]]
    if (is.symbol(head) || is.character(head)) as.character(head) else ""
  }
  uses <- function(code) {
    if (is.call(code)) {
      name <- called(code)
      found <- character()
      if (name %in% c("::", ":::")) found <- as.character(code[[2L]])
      if (name %in% naming) {
        for (argument in as.list(code)[-1L]) {
          if (is.character(argument) || (is.symbol(argument) && name %in% c("library", "require"))) {
            found <- c(found, as.character(argument))
          }
        }
      }
      return(unique(c(intersect(found, removed), unlist(lapply(as.list(code), uses)))))
    }
    if (is.expression(code) || is.pairlist(code)) {
      return(unique(unlist(lapply(as.list(code), uses))))
    }
    character()
  }
  defined <- function(code) {
    if (is.call(code)) {
      name <- called(code)
      target <- if (name %in% c("<-", "=", "<<-", "assign")) code[[2L]]
      return(c(
        if (is.symbol(target) || is.character(target)) as.character(target),
        if (name == "function") names(code[[2L]]),
        unlist(lapply(as.list(code), defined))
      ))
    }
    if (is.expression(code) || is.pairlist(code)) unlist(lapply(as.list(code), defined))
  }
  bare <- function(code, known) {
    if (is.call(code)) {
      name <- called(code)
      found <- c(
        if (is.symbol(code[[1L]])) name,
        if (name %in% c("local_mocked_bindings", "with_mocked_bindings")) names(code)
      )
      return(unique(c(
        intersect(found, known),
        unlist(lapply(as.list(code), bare, known))
      )))
    }
    if (is.expression(code) || is.pairlist(code)) {
      return(unique(unlist(lapply(as.list(code), bare, known))))
    }
    character()
  }
  lines <- character()
  add <- function(scope, path, test, code, known = character()) {
    names <- bare(code, known)
    packages <- c(uses(code), imported[names])
    names <- c(rep("", length(packages) - length(names)), names)
    for (index in seq_along(packages)) {
      fields <- c(scope, path, test, packages[[index]], names[[index]])
      fields <- gsub("\\", "\\\\", enc2utf8(fields), fixed = TRUE)
      fields <- gsub("\t", "\\t", fields, fixed = TRUE)
      fields <- gsub("\r", "\\r", fields, fixed = TRUE)
      fields <- gsub("\n", "\\n", fields, fixed = TRUE)
      lines <<- c(lines, paste(fields, collapse = "\t"))
    }
  }
  read <- function(path) parse(path, keep.source = FALSE, encoding = "UTF-8")

  for (path in list.files(".", "[.][Rr]$")) add("script", path, "", read(path))
  support <- list.files("testthat", "^(helper|setup|teardown).*[.][Rr]$")
  support <- lapply(setNames(nm = file.path("testthat", support)), read)
  known <- setdiff(names(imported), unlist(lapply(support, defined)))
  for (path in names(support)) {
    add("support", path, "", support[[path]], known)
  }
  for (name in list.files("testthat", "^test.*[.][Rr]$")) {
    path <- file.path("testthat", name)
    file <- read(path)
    local <- setdiff(known, defined(file))
    for (code in as.list(file)) {
      test <- if (is.call(code) && called(code) == "test_that") {
        match.call(function(desc, code) NULL, code)$desc
      }
      if (is.character(test)) {
        add("test", path, test, code, local)
      } else {
        add("file", path, "", code, local)
      }
    }
  }
  connection <- file(record, "wb")
  writeLines(c(unique(lines), "end"), connection, useBytes = TRUE)
  close(connection)
}
