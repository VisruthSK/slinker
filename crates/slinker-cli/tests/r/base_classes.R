base <- baseenv()
read_entries <- function(name) {
  entries <- strsplit(readLines(Sys.getenv(name)), " ", fixed = TRUE)
  setNames(lapply(entries, `[`, -1L), vapply(entries, `[[`, "", 1L))
}
declared <- read_entries("SLINKER_DECLARED")
families <- read_entries("SLINKER_FAMILIES")
plain_internals <- readLines(Sys.getenv("SLINKER_PLAIN_INTERNALS"))
pinned <- read_entries("SLINKER_PINNED")
class_setters <- c("class<-", "oldClass<-", ".class<-", "attributes<-", "mostattributes<-", "attr<-", "structure")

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

uses <- function(name, value) {
  formals <- as.list(formals(value))
  code <- as.call(c(quote(`{`), body(value), written(unname(formals))))
  scope <- list(name = name, formals = formals, assigned = assignments(code))
  locals <- c(names(formals), names(scope$assigned))
  names <- internals <- classes <- character()
  visit <- function(code, called = FALSE) {
    if (is.name(code)) {
      written_name <- as.character(code)
      if (called || !written_name %in% locals) names <<- c(names, written_name)
    } else if (is.pairlist(code) || is.expression(code)) {
      for (part in written(code)) visit(part)
    } else if (is.call(code)) {
      head <- if (is.name(code[[1L]])) as.character(code[[1L]]) else ""
      if (head == ".Internal") {
        internals <<- c(internals, as.character(code[[2L]][[1L]]))
        for (part in written(code[[2L]])[-1L]) visit(part)
      } else if (head %in% c("$", "@")) {
        visit(code[[2L]])
      } else if (head == "structure") {
        classes <<- c(classes, literal_classes(as.list(code)[["class"]], scope))
        for (part in written(code)[-1L]) visit(part)
      } else if (head %in% c("<-", "=") && is.call(code[[2L]])) {
        target <- code[[2L]]
        setter <- as.character(target[[1L]])[1L]
        if (setter %in% c("class", "oldClass")) {
          classes <<- c(classes, literal_classes(code[[3L]], scope))
        } else if (setter != "attr" || !is.character(target[[3L]]) || target[[3L]] == "class") {
          names <<- c(names, paste0(setter, "<-"))
        }
        for (part in written(target)[-1L]) visit(part)
        visit(code[[3L]])
      } else {
        visit(code[[1L]], called = TRUE)
        for (part in written(code)[-1L]) visit(part)
      }
    } else if (!is.null(attributes(code))) {
      classes <<- c(classes, attr(code, "class"))
    }
  }
  visit(code)
  list(names = unique(names), internals = unique(internals), classes = classes)
}

checksum <- function(name) {
  file <- tempfile()
  on.exit(unlink(file))
  code <- paste(deparse(get(name, base, inherits = FALSE)), collapse = "\n")
  writeBin(charToRaw(enc2utf8(code)), file)
  unname(tools::md5sum(file))
}

reached <- character()
created_by <- function(name) {
  pending <- name
  seen <- classes <- character()
  while (length(pending)) {
    current <- pending[1L]
    pending <- pending[-1L]
    if (current %in% seen || !exists(current, base, inherits = FALSE)) next
    seen <- c(seen, current)
    value <- get(current, base, inherits = FALSE)
    if (current != name && current %in% names(declared)) {
      classes <- c(classes, declared[[current]])
    } else if (current %in% names(pinned)) {
      if (current %in% names(declared)) classes <- c(classes, declared[[current]])
    } else if (current %in% class_setters) {
      classes <- c(classes, opaque(current))
    } else if (is.primitive(value)) {
    } else if (is.function(value)) {
      found <- uses(current, value)
      classes <- c(classes, found$classes, opaque(sprintf(".Internal(%s)", setdiff(found$internals, plain_internals))))
      pending <- c(pending, setdiff(found$names, seen))
    } else if (is.environment(value)) {
      classes <- c(classes, attr(value, "class"))
    } else {
      classes <- c(classes, unlist(rapply(list(value), function(part) attr(part, "class"), how = "unlist")), attr(value, "class"))
    }
  }
  reached <<- union(reached, seen)
  unique(classes)
}
family_of <- function(classes) unique(c(classes, unlist(families[vapply(families, function(family) any(classes %in% family), NA)])))

problems <- character()
report <- function(name, created, allowed) {
  undeclared <- setdiff(created, allowed)
  if (length(undeclared)) problems <<- c(problems, paste0(name, " can create undeclared ", toString(undeclared)))
}
for (name in intersect(names(pinned), ls(base, all.names = TRUE))) {
  if (!checksum(name) %in% pinned[[name]]) problems <- c(problems, paste("reread", name, "and pin", checksum(name)))
}
always <- families[["condition"]]
for (name in names(declared)) report(name, created_by(name), c(family_of(declared[[name]]), always))

generics <- c(reached, ls(.GenericArgsEnv), "Math", "Ops", "Summary")
for (family in families) for (class in family) {
  for (method in intersect(paste0(generics, ".", class), ls(base, all.names = TRUE))) {
    report(method, created_by(method), c(family, always))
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
report(library, raised, always)

writeLines(problems)
if (length(problems)) quit(status = 1L)
