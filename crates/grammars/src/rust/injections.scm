([
  (line_comment)
  (block_comment)
] @injection.content
  (#set! injection.language "comment"))

(macro_invocation
  macro: [
    (identifier) @_macro_name
    (scoped_identifier
      (identifier) @_macro_name .)
  ]
  (#not-any-of? @_macro_name "view" "html" "json")
  (token_tree) @injection.content
  (#set! injection.language "rust"))

(macro_invocation
  macro: [
    (identifier) @_macro_name
    (scoped_identifier
      (identifier) @_macro_name .)
  ]
  (#any-of? @_macro_name "view" "html")
  (token_tree) @injection.content
  (#set! injection.language "rstml"))

(macro_invocation
  macro: [
    (identifier) @_macro_name
    (scoped_identifier
      (identifier) @_macro_name .)
  ]
  (token_tree
    [
      (string_literal
        (string_content) @injection.content)
      (raw_string_literal
        (string_content) @injection.content)
    ])
  (#set! injection.language "sql")
  (#any-of? @_macro_name "sql"))

(macro_invocation
  macro: [
    (identifier) @_macro_name
    (scoped_identifier
      (identifier) @_macro_name .)
  ]
  (token_tree) @injection.content
  (#any-of? @_macro_name "sql")
  (#not-match? @injection.content "^[({\\[]\\s*(\"|r#*\")")
  (#set! injection.language "sql"))

(macro_invocation
  macro: [
    (identifier) @_macro_name
    (scoped_identifier
      (identifier) @_macro_name .)
  ]
  (token_tree
    [
      (string_literal
        (string_content) @injection.content)
      (raw_string_literal
        (string_content) @injection.content)
    ])
  (#set! injection.language "regex")
  (#any-of? @_macro_name "regex" "bytes_regex"))

(call_expression
  function: (scoped_identifier) @_fn_path
  arguments: (arguments
    [
      (string_literal
        (string_content) @injection.content)
      (raw_string_literal
        (string_content) @injection.content)
    ])
  (#match? @_fn_path ".*Regex(Builder)?::new")
  (#set! injection.language "regex"))
