status_reasons <- c(
  "200" = "OK",
  "202" = "Accepted",
  "301" = "Moved Permanently",
  "404" = "Not Found",
  "405" = "Method Not Allowed",
  "418" = "I'm a teapot",
  "502" = "Bad Gateway"
)

status_reason <- function(status) {
  reason <- status_reasons[as.character(status)]
  if (is.na(reason)) {
    stop("no description found for code: ", status, call. = FALSE)
  }
  unname(reason)
}

fetch_status <- function(x) {
  switch(
    class(x)[1],
    response = x$status_code,
    HttpResponse = x$status_code,
    list = x$status_code
  )
}
