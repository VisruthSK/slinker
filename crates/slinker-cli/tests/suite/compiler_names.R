settings <- commandArgs(TRUE)
folder <- settings[[1]]
imported <- settings[[2]] == "imported"
stored <- settings[[3]] == "stored"

compiler <- asNamespace("compiler")
handlers <- as.list(compiler$inlineHandlers, all.names = TRUE)
in_base <- vapply(handlers, function(handler) identical(handler$package, "base"), NA)
constants <- compiler$constNames
special <- unique(c(
  names(handlers)[in_base],
  compiler$foldFuns,
  compiler$languageFuns,
  constants
))
stopifnot(
  length(special) > 200,
  c("sum", "length", "is.character", "cumsum", "c", "[", "+", "pi", "T", "F") %in% special
)

blocked <- c("for", "while", "repeat", "if", "return", "{", "::", ":::", "<<-")
tested_alone <- c("<-", "function", "(", "=", "lazyLoadDBfetch")
loader <- parse(file.path(R.home("share"), "R", "nspackloader.R"))
used_by_loader <- c(all.names(loader), all.names(body(local)))
unusable <- setdiff(intersect(special, c(used_by_loader, "lazyLoadDBfetch")), blocked)
writeLines(unusable, file.path(folder, "unusable"))
writeLines(blocked, file.path(folder, "blocked"))
special <- setdiff(special, c(blocked, tested_alone, if (imported) used_by_loader))
special <- sort(special, method = "radix")

quoted <- function(name) sprintf("`%s`", name)
text <- function(name) encodeString(name, quote = "\"")
arguments <- function(name) {
  if (name %in% c("[<-", "[[<-", "$<-", "@<-")) return("y, 1, 1")
  if (name %in% c("$", "@")) return("y, z")
  if (name %in% c("break", "next")) return("")
  signature <- args(get(name, baseenv()))
  if (is.null(signature)) return("1, 1")
  if (is.null(formals(signature))) return("")
  required <- vapply(formals(signature), identical, NA, quote(expr = ))
  toString(rep("1", max(1L, sum(required & names(required) != "..."))))
}
constant <- special %in% constants
call <- sprintf("%s(%s)", quoted(special), vapply(special, arguments, ""))
use <- ifelse(constant, quoted(special), call)
mapped <- ifelse(constant, "sapply(%1$s, identity)", "sapply(1, %1$s)")
invoked <- ifelse(constant, "do.call(identity, pairlist(%1$s))", "do.call(%1$s, alist(1))")
code <- paste0(
  "use", seq_along(special), " <- function(x = ", use, ") pairlist(",
  "called = ", use,
  ", value = identity(", quoted(special), ")",
  ", mapped = ", sprintf(mapped, quoted(special)),
  ", invoked = ", sprintf(invoked, quoted(special)),
  ", defaulted = x",
  ", nested = Reduce(function(a, b) ", use, ", 1:2))"
)
code <- c(code, paste0("tested <- function() ", paste(deparse(special), collapse = "\n")))

value <- if (stored) "structure(function(...) \"own\", stored = TRUE)" else "function(...) \"own\""
definitions <- sprintf("%s <- %s", quoted(special), ifelse(constant, "\"own\"", value))
exports <- "exportPattern(\"^use[0-9]+$\")"
write <- function(name, lines) writeLines(lines, file.path(folder, name))
if (imported) {
  write("linked-namespace", sprintf("export(%s)", text(special)))
  write("linked-code", definitions)
  write("root-namespace", c(sprintf("importFrom(linkdep, %s)", text(special)), exports))
  write("root-code", code)
} else {
  write("linked-namespace", "export(give)")
  write("linked-code", "give <- function() \"linked\"")
  write("root-namespace", c("importFrom(linkdep, give)", exports, "export(given)"))
  write("root-code", c(code, "given <- function() give()", definitions))
}
