default_template <- "{{reason}} (HTTP {{status}})"
default_template_verbose <- "{{reason}} (HTTP {{status}}).{{#message}}\n - {{message}}{{/message}}{{^message}}\n - no details{{/message}}"

check_behavior <- function(behavior) {
  stopifnot(inherits(behavior, "character"))
  if (!behavior %in% c("stop", "warning", "message")) {
    stop("'behavior' must be one of stop, warning, or message", call. = FALSE)
  }
}

check_template <- function(template, name) {
  if (!inherits(template, "character")) {
    stop("'", name, "' must be of class character", call. = FALSE)
  }
}

http_handler <- function(
  behavior = "stop",
  call. = FALSE,
  message_template = default_template,
  message_template_verbose = default_template_verbose,
  muffle = FALSE
) {
  check_behavior(behavior)
  check_template(message_template, "message_template")
  check_template(message_template_verbose, "message_template_verbose")
  structure(
    list(
      name = "HTTP Error",
      behavior = behavior,
      call. = call.,
      message_template = message_template,
      message_template_verbose = message_template_verbose,
      muffle = muffle
    ),
    class = "http_handler"
  )
}

set_behavior <- function(handler, behavior) {
  check_behavior(behavior)
  handler$behavior <- behavior
  handler
}

print.http_handler <- function(x, ...) {
  cat(sprintf("<%s>", x$name), sep = "\n")
  cat(paste0("  behavior: ", x$behavior), sep = "\n")
  cat(
    paste0("  message_template: ", gsub("\n", "\\\\n", x$message_template)),
    sep = "\n"
  )
  cat(
    paste0(
      "  message_template_verbose: ",
      gsub("\n", "\\\\n", x$message_template_verbose)
    ),
    sep = "\n"
  )
  invisible(x)
}

make_condition <- function(response, type, call, mssg, template) {
  status <- fetch_status(response)
  data <- list(reason = status_reason(status), status = status, message = mssg)
  message <- whisker::whisker.render(template, data)
  status_type <- (status %/% 100) * 100
  http_class <- paste0("http_", unique(c(status, status_type, "error")))
  structure(
    list(message = message, call = call),
    class = c(http_class, type, "condition")
  )
}

handle <- function(
  handler,
  response,
  mssg = "",
  template = handler$message_template
) {
  call <- if (handler$call.) sys.call(-1) else NULL
  if (handler$muffle && fetch_status(response) < 300) {
    return(invisible(response))
  }
  switch(
    handler$behavior,
    stop = stop(make_condition(response, "error", call, mssg, template)),
    warning = warning(make_condition(response, "warning", call, mssg, template)),
    message = message(make_condition(response, "message", call, mssg, template))
  )
}

handle_verbose <- function(
  handler,
  response,
  mssg = handler$details,
  template = handler$message_template_verbose
) {
  handle(handler, response, mssg, template)
}
