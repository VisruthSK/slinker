function(package, libraries, removed, state, script, record) {
  if (utils::packageVersion("base") < "4.1") stop("verification needs R 4.1 or later")
  file.create(record)
  write <- function(line) {
    connection <- file(record, "ab")
    on.exit(close(connection))
    writeLines(line, connection, useBytes = TRUE)
  }
  clean <- function(text) {
    text <- iconv(enc2utf8(paste(text, collapse = "\n")), "UTF-8", "UTF-8", sub = "byte")
    text <- gsub("\\", "\\\\", text, fixed = TRUE)
    text <- gsub("\t", "\\t", text, fixed = TRUE)
    text <- gsub("\r", "\\r", text, fixed = TRUE)
    gsub("\n", "\\n", text, fixed = TRUE)
  }
  add <- function(...) {
    fields <- vapply(list(...), clean, "")
    write(paste(fields, collapse = "\t"))
  }
  finish <- function() write("end")

  .libPaths(libraries, include.site = FALSE)
  visible <- vapply(removed, function(name) nzchar(system.file(package = name)), NA)
  early <- vapply(removed, isNamespaceLoaded, NA)
  wrong <- c(
    if (state == "absent") {
      sprintf("`%s` is still installed where R can find it", removed[visible])
    } else {
      sprintf("`%s` is not installed", removed[!visible])
    },
    sprintf("`%s` is loaded before the tests start", removed[early])
  )
  if (length(wrong)) {
    add("invalid", wrong)
    return(finish())
  }
  if (state == "loaded") {
    for (name in removed) loadNamespace(name)
  }

  setHook(packageEvent(package, "onLoad"), function(name, path) {
    add("root", normalizePath(path, winslash = "/"))
  })
  setHook(packageEvent("testthat", "onLoad"), function(...) {
    add("testthat")
    recorder <- R6::R6Class(
      "SlinkerRecorder",
      inherit = testthat::Reporter,
      public = list(
        file = "",
        start_file = function(name) self$file <- basename(name),
        add_result = function(context, test, result) {
          kind <- sub("^expectation_", "", class(result)[[1L]])
          name <- if (is.null(test)) "" else test
          add("expectation", self$file, name, kind, conditionMessage(result))
        }
      )
    )
    options(
      testthat.default_check_reporter = recorder,
      testthat.default_reporter = recorder
    )
    testthat::set_reporter(recorder$new())
  })

  add("expressions", length(parse(script, keep.source = FALSE)))
  tryCatch(
    source(script, echo = TRUE, max.deparse.length = Inf),
    error = function(error) add("error", conditionMessage(error))
  )
  finish()
}
