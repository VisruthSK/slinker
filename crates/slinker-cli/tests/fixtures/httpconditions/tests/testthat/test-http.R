test_that("http chooses a behavior from the status code", {
  expect_message(http(httr_response(200)), "OK (HTTP 200)", fixed = TRUE)
  expect_warning(http(crul_response(301)), "Moved Permanently (HTTP 301)", fixed = TRUE)
  expect_error(http(curl_response(502)), "Bad Gateway (HTTP 502)", fixed = TRUE)
})

test_that("http accepts a behavior, a template and muffle", {
  expect_message(http(httr_response(404), behavior = "message"), "Not Found")
  expect_error(http(curl_response(404), message_template = "{{status}}!"), "404!", fixed = TRUE)
  response <- curl_response(202)
  expect_identical(http(response, muffle = TRUE), response)
})

test_that("http404 uses its own handler", {
  expect_error(http404(httr_response(404)), "Not Found", class = "http_404")
  expect_error(http404(curl_response(404)), "Not Found", class = "http_404")
  expect_error(http404("asdf"), "no 'http404' method for character")
})

test_that("http fails well", {
  expect_error(http(5), "no 'http' method for numeric")
  expect_error(http(mtcars), "no 'http' method for data.frame")
  expect_error(http(httr_response(404), behavior = "asdf"), "'behavior' must be one of")
  expect_error(http(httr_response(599)), "no description found for code: 599")
  expect_error(http(list()), "curl response list must have named elements")
  expect_error(http(list(a = 5)), "found list names 'a'")
  expect_error(
    http(list(url = 5, status_code = 5, headers = 5, modified = 5, times = 5)),
    "is not TRUE"
  )
})
