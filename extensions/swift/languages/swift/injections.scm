([
  (comment)
  (multiline_comment)
] @injection.content
  (#set! injection.language "comment"))

((regex_literal) @injection.content
  (#set! injection.language "regex"))
