([
  (line_comment)
  (block_comment)
] @injection.content
  (#set! injection.language "comment"))

((method_invocation
  object: (identifier) @_class
  name: (identifier) @_method
  arguments: (argument_list
    .
    (string_literal
      (string_fragment) @injection.content)))
  (#eq? @_class "Pattern")
  (#any-of? @_method "compile" "matches")
  (#set! injection.language "regex"))
