http <- function(
  response,
  behavior = "auto",
  message_template = default_template,
  muffle = FALSE
) {
  UseMethod("http")
}

http_ <- function(
  response,
  behavior = "auto",
  message_template = default_template,
  muffle = FALSE
) {
  behavior <- toggle_behavior(fetch_status(response), behavior)
  handle(http_handler(behavior, FALSE, message_template, muffle = muffle), response)
}

http.default <- function(
  response,
  behavior = "auto",
  message_template = default_template,
  muffle = FALSE
) {
  stop("no 'http' method for ", class(response)[[1L]], call. = FALSE)
}

http.response <- http_

http.HttpResponse <- http_

http.list <- function(
  response,
  behavior = "auto",
  message_template = default_template,
  muffle = FALSE
) {
  check_curl_list(response)
  http_(response, behavior, message_template, muffle)
}

http404 <- function(
  response,
  behavior = "auto",
  message_template = default_template,
  muffle = FALSE
) {
  UseMethod("http404")
}

http404_ <- function(
  response,
  behavior = "auto",
  message_template = default_template,
  muffle = FALSE
) {
  behavior <- toggle_behavior(fetch_status(response), behavior)
  handler <- http_not_found(
    behavior = behavior,
    message_template = message_template,
    muffle = muffle
  )
  handle(handler, response)
}

http404.default <- function(
  response,
  behavior = "auto",
  message_template = default_template,
  muffle = FALSE
) {
  stop("no 'http404' method for ", class(response)[[1L]], call. = FALSE)
}

http404.response <- http404_

http404.HttpResponse <- http404_

http404.list <- function(
  response,
  behavior = "auto",
  message_template = default_template,
  muffle = FALSE
) {
  check_curl_list(response)
  http404_(response, behavior, message_template, muffle)
}

check_curl_list <- function(x) {
  if (length(names(x)) == 0) {
    stop("curl response list must have named elements - see docs")
  }
  if (!all(c("url", "status_code", "headers", "modified", "times") %in% names(x))) {
    stop(
      "found list names '",
      paste0(names(x), collapse = ", "),
      "' - indicating input not likely a curl response - see docs"
    )
  }
  stopifnot(inherits(x$url, "character"))
  stopifnot(inherits(x$headers, "raw"))
  stopifnot(inherits(x$times, "numeric"))
  if (!is.null(x$content)) stopifnot(inherits(x$content, "raw"))
}

toggle_behavior <- function(status, behavior) {
  stopifnot(inherits(behavior, "character"))
  if (!behavior %in% c("stop", "warning", "message", "auto")) {
    stop(
      "'behavior' must be one of stop, warning, message, or auto",
      call. = FALSE
    )
  }
  if (behavior != "auto") {
    return(behavior)
  }
  switch(
    as.character((status %/% 100) * 100),
    "100" = "message",
    "200" = "message",
    "300" = "warning",
    "400" = "stop",
    "500" = "stop"
  )
}
