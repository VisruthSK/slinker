httr_response <- function(status_code, headers = list()) {
  structure(
    list(status_code = status_code, headers = headers),
    class = "response"
  )
}

crul_response <- function(status_code) {
  structure(list(status_code = status_code), class = "HttpResponse")
}

curl_response <- function(status_code) {
  list(
    url = "https://example.com",
    status_code = status_code,
    headers = charToRaw("a"),
    modified = NA,
    times = 5,
    content = charToRaw("b")
  )
}
