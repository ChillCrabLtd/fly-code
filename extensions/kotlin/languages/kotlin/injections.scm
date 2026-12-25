([
  (line_comment)
  (multiline_comment)
] @injection.content
  (#set! injection.language "comment"))

((call_expression
  (navigation_expression
    (string_literal
      (string_content) @injection.content)
    (navigation_suffix
      (simple_identifier) @_function)))
  (#eq? @_function "toRegex")
  (#set! injection.language "regex"))

((call_expression
  (simple_identifier) @_function
  (call_suffix
    (value_arguments
      (value_argument
        (string_literal
          (string_content) @injection.content)))))
  (#eq? @_function "Regex")
  (#set! injection.language "regex"))
