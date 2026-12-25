test_that("a handler stops, warns or sends a message", {
  response <- httr_response(418)

  expect_error(handle(http_handler(), response), "I'm a teapot (HTTP 418)", fixed = TRUE)
  expect_warning(handle(http_handler("warning"), response), "HTTP 418")
  expect_message(handle(http_handler("message"), response), "HTTP 418")
  expect_null(suppressMessages(handle(http_handler("message"), response)))
})

test_that("a condition carries its status classes, message and call", {
  condition <- tryCatch(handle(http_handler(), httr_response(404)), error = identity)

  expect_identical(
    class(condition),
    c("http_404", "http_400", "http_error", "error", "condition")
  )
  expect_identical(conditionMessage(condition), "Not Found (HTTP 404)")
  expect_null(conditionCall(condition))

  fetch <- function() handle(http_handler(call. = TRUE), httr_response(404))
  condition <- tryCatch(fetch(), http_404 = identity)
  expect_identical(conditionCall(condition), quote(fetch()))
})

test_that("a caller can catch a family of status codes", {
  caught <- tryCatch(handle(http_handler("warning"), crul_response(502)), http_500 = conditionMessage)
  expect_identical(caught, "Bad Gateway (HTTP 502)")
})

test_that("templates can be replaced", {
  custom <- http_handler(message_template = "{{status}} - foobar - {{{reason}}}")
  expect_error(handle(custom, httr_response(418)), "418 - foobar - I'm a teapot", fixed = TRUE)
  expect_error(
    handle(http_handler(), httr_response(404), "try again", "{{status}}: {{message}}"),
    "404: try again",
    fixed = TRUE
  )
})

test_that("a missing variable renders as nothing", {
  expect_error(handle(http_handler(message_template = "<{{absent}}>"), httr_response(404)), "<>", fixed = TRUE)
})

test_that("muffle returns a successful response", {
  response <- httr_response(200)
  expect_identical(handle(http_handler(muffle = TRUE), response), response)
  expect_error(handle(http_handler(muffle = TRUE), httr_response(404)), "Not Found")
})

test_that("behavior can be changed", {
  handler <- set_behavior(http_handler(), "message")
  expect_message(handle(handler, httr_response(404)), "Not Found")
  expect_error(set_behavior(handler, "asdf"), "must be one of stop, warning, or message")
})

test_that("a handler prints its templates", {
  expect_identical(
    capture.output(print(http_handler(message_template_verbose = "{{status}}\n{{message}}"))),
    c(
      "<HTTP Error>",
      "  behavior: stop",
      "  message_template: {{reason}} (HTTP {{status}})",
      "  message_template_verbose: {{status}}\\n{{message}}"
    )
  )
})

test_that("a handler rejects bad settings", {
  expect_error(http_handler(name = "asdf"), "unused argument")
  expect_error(http_handler(behavior = 5), "is not TRUE")
  expect_error(http_handler(message_template = 5), "'message_template' must be of class character")
})

test_that("a malformed template fails", {
  broken <- http_handler(message_template = "{{#reason}}open")
  expect_error(handle(broken, httr_response(404)), "reason")
})
