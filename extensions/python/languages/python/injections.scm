((comment) @injection.content
  (#set! injection.language "comment"))

([
  (call
    [
      (attribute
        attribute: (identifier))
      (identifier)
    ]
    arguments: (argument_list
      (comment) @_comment
      (string
        (string_content) @injection.content) @injection.host))
  ((comment) @_comment
    .
    (expression_statement
      (assignment
        right: (string
          (string_content) @injection.content) @injection.host)))
  ((comment) @_comment
    .
    (block
      .
      (expression_statement
        (assignment
          right: (string
            (string_content) @injection.content) @injection.host))))
]
  (#match? @_comment "^(#|#\\s+)(?i:sql)\\s*$")
  (#set! injection.language "sql"))
