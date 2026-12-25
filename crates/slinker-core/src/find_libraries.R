base::local({
  arguments <- base::commandArgs(TRUE)
  if (base::length(arguments) > 1L) base::.libPaths(arguments[-1L])
  found <- base::file(arguments[[1L]], "wb")
  base::writeLines(base::enc2utf8(base::.libPaths()), found, useBytes = TRUE)
  base::close(found)
})
