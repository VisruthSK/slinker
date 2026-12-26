function(removed, record) {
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
  lines <- character()
  add <- function(scope, path, test, packages) {
    for (package in packages) {
      fields <- c(scope, path, test, package)
      fields <- gsub("\\", "\\\\", enc2utf8(fields), fixed = TRUE)
      fields <- gsub("\t", "\\t", fields, fixed = TRUE)
      fields <- gsub("\r", "\\r", fields, fixed = TRUE)
      fields <- gsub("\n", "\\n", fields, fixed = TRUE)
      lines <<- c(lines, paste(fields, collapse = "\t"))
    }
  }
  read <- function(path) parse(path, keep.source = FALSE, encoding = "UTF-8")

  for (path in list.files(".", "[.][Rr]$")) add("script", path, "", uses(read(path)))
  for (name in list.files("testthat", "^(helper|setup|teardown).*[.][Rr]$")) {
    add("support", file.path("testthat", name), "", uses(read(file.path("testthat", name))))
  }
  for (name in list.files("testthat", "^test.*[.][Rr]$")) {
    path <- file.path("testthat", name)
    for (code in as.list(read(path))) {
      found <- uses(code)
      test <- if (is.call(code) && called(code) == "test_that") {
        match.call(function(desc, code) NULL, code)$desc
      }
      if (is.character(test)) add("test", path, test, found) else add("file", path, "", found)
    }
  }
  connection <- file(record, "wb")
  writeLines(c(unique(lines), "end"), connection, useBytes = TRUE)
  close(connection)
}
