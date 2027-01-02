known <- readLines(Sys.getenv("SLINKER_KNOWN_CLASSES"))
with_known_methods <- c("base", "graphics", "grDevices", "methods", "stats", "utils")
class_setters <- c("class<-", "oldClass<-", ".class<-", "attributes<-", "mostattributes<-", "attr<-")
computes_a_class <- c(
  "base::.Date",
  "base::.decode_numeric_version",
  "base::.difftime",
  "base::.make_numeric_version",
  "base::.POSIXct",
  "base::.POSIXlt",
  "base::[.data.frame",
  "base::[.POSIXlt",
  "base::[[.POSIXlt",
  "base::[<-.data.frame",
  "base::all.equal.factor",
  "base::as.data.frame.data.frame",
  "base::c.hexmode",
  "base::c.octmode",
  "base::loadNamespace",
  "base::errorCondition",
  "base::format.AsIs",
  "base::I",
  "base::messageCondition",
  "base::noquote",
  "base::print.AsIs",
  "base::print.noquote",
  "base::warningCondition",
  "base::xtfrm.AsIs",
  "graphics::boxplot.default",
  "grDevices::pattern",
  "grid::[.unit",
  "grid::grob",
  "grid::gTree",
  "grid::Ops.unit",
  "grid::pSummary",
  "grid::single_unit",
  "grid::Summary.unit",
  "grid::unit.c",
  "grid::unresolvePattern.GridResolvedPattern",
  "methods::.newSignature",
  "methods::.simpleCoerceExpr",
  "methods::fixPre1.8",
  "methods::makeExtends",
  "methods::S3Class<-",
  "methods::S3Part",
  "methods::S3Part<-",
  "methods::setDataPart",
  "methods::tryNew",
  "parallel::mcfork",
  "stats::.preformat.ts",
  "stats::get_all_vars",
  "stats::glm",
  "stats::na.omit.ts",
  "stats::print.mtable",
  "stats::proj.aovlist",
  "stats::summary.mlm",
  "stats::t.ts",
  "stats::ts",
  "stats::tsp<-",
  "tools::.install_package_Rd_objects",
  "tools::.make_news_db",
  "tools::as.character.Rd",
  "utils::.bibentry_elt_fld_gets",
  "utils::print.ls_str",
  "utils::str.default",
  "utils::unlist.relistable"
)

written <- function(code) {
  parts <- as.list(code)
  parts[!vapply(seq_along(parts), function(index) identical(parts[[index]], quote(expr = )), NA)]
}
opaque <- function(what) if (length(what)) paste0("?", gsub(" ", "", what))

literal_classes <- function(value, scope, seen = character()) {
  again <- function(part) literal_classes(part, scope, seen)
  if (is.null(value) || is.character(value)) return(value)
  if (is.name(value)) {
    name <- as.character(value)
    if (name %in% seen) return(NULL)
    from_caller <- if (name %in% names(scope$formals)) opaque(paste0(scope$name, "(", name, ")"))
    sources <- c(written(scope$formals[names(scope$formals) == name]), scope$assigned[names(scope$assigned) == name])
    if (!length(sources) && is.null(from_caller)) return(opaque(paste0(scope$name, ":", name)))
    return(c(from_caller, unlist(lapply(unname(sources), literal_classes, scope, c(seen, name)))))
  }
  head <- if (is.call(value) && is.name(value[[1L]])) as.character(value[[1L]]) else ""
  if (head %in% c("c", "unique", "{", "(")) return(unlist(lapply(written(value)[-1L], again)))
  if (head == "if") return(unlist(lapply(written(value)[-(1:2)], again)))
  if (head %in% c("class", "oldClass")) return(NULL)
  opaque(paste0(scope$name, ":", deparse(value)[1L]))
}

assignments <- function(code) {
  found <- list()
  visit <- function(code) {
    if (is.call(code) || is.pairlist(code)) {
      if (is.call(code) && is.name(code[[1L]]) && as.character(code[[1L]]) %in% c("<-", "=") && is.name(code[[2L]])) {
        found <<- c(found, setNames(list(code[[3L]]), as.character(code[[2L]])))
      }
      for (part in written(code)) visit(part)
    }
  }
  visit(code)
  found
}

classes_set_by <- function(name, value) {
  formals <- as.list(formals(value))
  code <- as.call(c(quote(`{`), body(value), written(unname(formals))))
  scope <- list(name = name, formals = formals, assigned = assignments(code))
  classes <- character()
  visit <- function(code) {
    if (is.pairlist(code) || is.expression(code)) {
      for (part in written(code)) visit(part)
    } else if (is.call(code)) {
      head <- if (is.name(code[[1L]])) as.character(code[[1L]]) else ""
      if (head == "structure") {
        classes <<- c(classes, literal_classes(as.list(code)[["class"]], scope))
      } else if (head %in% c("<-", "=") && is.call(code[[2L]])) {
        target <- code[[2L]]
        setter <- as.character(target[[1L]])[1L]
        sets_class <- setter %in% c("class", "oldClass") ||
          setter == "attr" && (!is.character(target[[3L]]) || target[[3L]] == "class")
        if (sets_class) classes <<- c(classes, literal_classes(code[[3L]], scope))
      } else if (head %in% class_setters) {
        classes <<- c(classes, opaque(paste0(name, ":", deparse(code)[1L])))
      }
      for (part in written(code)) visit(part)
    } else if (!is.null(attributes(code))) {
      classes <<- c(classes, attr(code, "class"))
    }
  }
  visit(code)
  unique(classes)
}

packages <- rownames(installed.packages(.Library, priority = "base"))
functions <- lapply(setNames(nm = packages), function(package) {
  if (package == "base") return(baseenv())
  code <- file.path(.Library, package, "R", package)
  held <- new.env()
  if (file.exists(paste0(code, ".rdb"))) lazyLoad(code, held)
  held
})
registered <- function(package) {
  if (package == "base") return(ls(baseenv(), all.names = TRUE))
  parseNamespaceFile(package, .Library)$S3methods[, 2L]
}
suffixes <- function(name) {
  dots <- gregexpr(".", name, fixed = TRUE)[[1L]]
  if (dots[1L] > 0L) substring(name, dots + 1L)
}
known <- c(known, unlist(lapply(with_known_methods, function(package) {
  if (package == "base") unlist(lapply(registered(package), suffixes)) else registered(package)
})))

problems <- character()
for (package in packages) for (name in ls(functions[[package]], all.names = TRUE)) {
  value <- get(name, functions[[package]], inherits = FALSE)
  if (!is.function(value) || is.primitive(value)) next
  classes <- classes_set_by(name, value)
  is_computed <- startsWith(classes, "?")
  label <- paste0(package, "::", name)
  unlisted <- setdiff(classes[!is_computed], known)
  if (length(unlisted)) problems <- c(problems, paste(label, "creates unlisted", toString(unlisted)))
  if (any(is_computed) && !label %in% computes_a_class) {
    problems <- c(problems, paste(label, "computes a class:", toString(classes[is_computed])))
  }
}

libraries <- c(
  file.path(R.home("bin"), "R.dll"),
  file.path(R.home("lib"), c("libR.so", "libR.dylib")),
  file.path(R.home("bin"), "exec", "R")
)
library <- libraries[file.exists(libraries)][1L]
bytes <- readBin(library, "raw", file.size(library))
bytes[bytes < as.raw(0x20) | bytes > as.raw(0x7e)] <- as.raw(0x0a)
words <- strsplit(rawToChar(bytes), "\n", fixed = TRUE)[[1L]]
raised <- grep("^[A-Za-z]+(Error|Warning|Condition)$", unique(words), value = TRUE)
c_symbols <- c(
  "GetLastError",
  "SetLastError",
  "getError",
  "noBreakWarning",
  "vsignalError",
  "oldInError",
  "vsignalWarning",
  "getInterruptCondition",
  "immediateWarning",
  "abortOnError",
  "signalMissingArgError",
  "raiseLexError",
  "raiseParseError",
  "FinalizeSrcRefStateOnError",
  "RestoreError",
  "PartialMatchWarningCondition",
  "arseError"
)
raised <- setdiff(raised, c_symbols)
stopifnot("subscriptOutOfBoundsError" %in% raised)
connections <- list(
  file("x"), gzfile("x"), bzfile("x"), xzfile("x"), unz("x:y", "y"), url("http://localhost"), pipe("exit"),
  textConnection("x"), rawConnection(raw()), stdin()
)
made_in_c <- unlist(lapply(connections, class))
unlisted <- setdiff(c(raised, made_in_c), known)
if (length(unlisted)) problems <- c(problems, paste("compiled code creates unlisted", toString(unlisted)))

writeLines(problems)
if (length(problems)) quit(status = 1L)
