page_template <- "<h1>{{status}} {{reason}}</h1>
<p>{{message}}</p>
{{#has_headers}}
<dl>
{{#headers}}
<dt>{{name}}</dt><dd>{{value}}</dd>
{{/headers}}
</dl>
{{/has_headers}}
{{^has_headers}}
<p>No headers.</p>
{{/has_headers}}
{{! the footer is trusted markup }}
{{{footer}}}"

http_error_page <- function(
  response,
  mssg = "",
  footer = "<hr>",
  template = page_template
) {
  status <- fetch_status(response)
  headers <- response$headers
  whisker.render(
    template,
    list(
      status = status,
      reason = status_reason(status),
      message = mssg,
      has_headers = length(headers) > 0,
      headers = unname(iteratelist(headers)),
      footer = footer
    )
  )
}

http_status_line <- function(response) {
  status <- fetch_status(response)
  reason <- status_reason(status)
  whisker.render("{{status}} {{reason}}")
}
