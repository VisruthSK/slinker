test_that("a page escapes text, keeps the footer and lists headers", {
  response <- httr_response(404, list(Server = "nginx", Via = "a & b"))
  expect_identical(
    http_error_page(response, "<b>gone</b>", "<footer>bye</footer>"),
    paste(
      c(
        "<h1>404 Not Found</h1>",
        "<p>&lt;b&gt;gone&lt;/b&gt;</p>",
        "<dl>",
        "<dt>Server</dt><dd>nginx</dd>",
        "<dt>Via</dt><dd>a &amp; b</dd>",
        "</dl>",
        "<footer>bye</footer>"
      ),
      collapse = "\n"
    )
  )
})

test_that("a page without headers says so", {
  expect_match(http_error_page(httr_response(502)), "<p>No headers.</p>\n<hr>", fixed = TRUE)
})

test_that("a template without data uses the variables of its caller", {
  expect_identical(http_status_line(httr_response(404)), "404 Not Found")
})
