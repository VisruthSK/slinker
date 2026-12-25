test_that("a named handler explains itself when verbose", {
  condition <- tryCatch(
    handle_verbose(http_method_not_allowed(), httr_response(405)),
    http_405 = identity
  )
  expect_identical(
    conditionMessage(condition),
    paste0(
      "Method Not Allowed (HTTP 405).\n",
      " - The method specified in the Request-Line is not allowed for the resource."
    )
  )
})

test_that("a handler without details says so", {
  expect_error(
    handle_verbose(http_bad_gateway(), httr_response(502)),
    "Bad Gateway (HTTP 502).\n - no details",
    fixed = TRUE
  )
})

test_that("a handler is found by its status code", {
  expect_identical(find_handler(418)()$name, "Teapot")
  expect_warning(handle(find_handler(404)(behavior = "warning"), httr_response(404)), "Not Found")
  expect_error(find_handler(999), "no method found for 999")
})
