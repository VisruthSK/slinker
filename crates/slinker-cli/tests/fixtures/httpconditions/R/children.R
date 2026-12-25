named_handler <- function(name, status_code, details, ...) {
  handler <- http_handler(...)
  handler$name <- name
  handler$status_code <- status_code
  handler$details <- details
  handler
}

http_not_found <- function(...) {
  named_handler(
    "Not Found",
    404,
    "The server has not found anything matching the Request-URI.",
    ...
  )
}

http_method_not_allowed <- function(...) {
  named_handler(
    "Method Not Allowed",
    405,
    "The method specified in the Request-Line is not allowed for the resource.",
    ...
  )
}

http_teapot <- function(...) {
  named_handler(
    "Teapot",
    418,
    "The server refuses to brew coffee because it is, permanently, a teapot.",
    ...
  )
}

http_bad_gateway <- function(...) {
  named_handler("Bad Gateway", 502, NULL, ...)
}

find_handler <- function(status_code) {
  switch(
    as.character(status_code),
    "404" = http_not_found,
    "405" = http_method_not_allowed,
    "418" = http_teapot,
    "502" = http_bad_gateway,
    stop("no method found for ", status_code)
  )
}
