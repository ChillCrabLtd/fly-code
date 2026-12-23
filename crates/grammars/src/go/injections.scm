((comment) @injection.content
  (#set! injection.language "comment"))

(call_expression
  (selector_expression) @_function
  (#any-of? @_function
    "regexp.Match" "regexp.MatchReader" "regexp.MatchString" "regexp.Compile" "regexp.CompilePOSIX"
    "regexp.MustCompile" "regexp.MustCompilePOSIX")
  (argument_list
    .
    [
      (raw_string_literal)
      (interpreted_string_literal)
    ] @injection.content
    (#set! injection.language "regex")))

([
  (const_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (var_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (assignment_statement
    left: (expression_list)
    "="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (short_var_declaration
    left: (expression_list)
    ":="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (composite_literal
    body: (literal_value
      (keyed_element
        (comment) @_comment
        value: (literal_element
          [
            (interpreted_string_literal
              (interpreted_string_literal_content) @injection.content)
            (raw_string_literal
              (raw_string_literal_content) @injection.content)
          ]))))
  (expression_statement
    (call_expression
      (argument_list
        (comment) @_comment
        [
          (interpreted_string_literal
            (interpreted_string_literal_content) @injection.content)
          (raw_string_literal
            (raw_string_literal_content) @injection.content)
        ])))
]
  (#match? @_comment "^\\/\\*\\s*sql\\s*\\*\\/$")
  (#set! injection.language "sql"))

([
  (const_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (var_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (assignment_statement
    left: (expression_list)
    "="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (short_var_declaration
    left: (expression_list)
    ":="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (composite_literal
    body: (literal_value
      (keyed_element
        (comment) @_comment
        value: (literal_element
          [
            (interpreted_string_literal
              (interpreted_string_literal_content) @injection.content)
            (raw_string_literal
              (raw_string_literal_content) @injection.content)
          ]))))
  (expression_statement
    (call_expression
      (argument_list
        (comment) @_comment
        [
          (interpreted_string_literal
            (interpreted_string_literal_content) @injection.content)
          (raw_string_literal
            (raw_string_literal_content) @injection.content)
        ])))
]
  (#match? @_comment "^\\/\\*\\s*json\\s*\\*\\/")
  (#set! injection.language "json"))

([
  (const_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (var_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (assignment_statement
    left: (expression_list)
    "="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (short_var_declaration
    left: (expression_list)
    ":="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (composite_literal
    body: (literal_value
      (keyed_element
        (comment) @_comment
        value: (literal_element
          [
            (interpreted_string_literal
              (interpreted_string_literal_content) @injection.content)
            (raw_string_literal
              (raw_string_literal_content) @injection.content)
          ]))))
  (expression_statement
    (call_expression
      (argument_list
        (comment) @_comment
        [
          (interpreted_string_literal
            (interpreted_string_literal_content) @injection.content)
          (raw_string_literal
            (raw_string_literal_content) @injection.content)
        ])))
]
  (#match? @_comment "^\\/\\*\\s*yaml\\s*\\*\\/")
  (#set! injection.language "yaml"))

([
  (const_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (var_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (assignment_statement
    left: (expression_list)
    "="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (short_var_declaration
    left: (expression_list)
    ":="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (composite_literal
    body: (literal_value
      (keyed_element
        (comment) @_comment
        value: (literal_element
          [
            (interpreted_string_literal
              (interpreted_string_literal_content) @injection.content)
            (raw_string_literal
              (raw_string_literal_content) @injection.content)
          ]))))
  (expression_statement
    (call_expression
      (argument_list
        (comment) @_comment
        [
          (interpreted_string_literal
            (interpreted_string_literal_content) @injection.content)
          (raw_string_literal
            (raw_string_literal_content) @injection.content)
        ])))
]
  (#match? @_comment "^\\/\\*\\s*xml\\s*\\*\\/")
  (#set! injection.language "xml"))

([
  (const_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (var_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (assignment_statement
    left: (expression_list)
    "="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (short_var_declaration
    left: (expression_list)
    ":="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (composite_literal
    body: (literal_value
      (keyed_element
        (comment) @_comment
        value: (literal_element
          [
            (interpreted_string_literal
              (interpreted_string_literal_content) @injection.content)
            (raw_string_literal
              (raw_string_literal_content) @injection.content)
          ]))))
  (expression_statement
    (call_expression
      (argument_list
        (comment) @_comment
        [
          (interpreted_string_literal
            (interpreted_string_literal_content) @injection.content)
          (raw_string_literal
            (raw_string_literal_content) @injection.content)
        ])))
]
  (#match? @_comment "^\\/\\*\\s*html\\s*\\*\\/")
  (#set! injection.language "html"))

([
  (const_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (var_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (assignment_statement
    left: (expression_list)
    "="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (short_var_declaration
    left: (expression_list)
    ":="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (composite_literal
    body: (literal_value
      (keyed_element
        (comment) @_comment
        value: (literal_element
          [
            (interpreted_string_literal
              (interpreted_string_literal_content) @injection.content)
            (raw_string_literal
              (raw_string_literal_content) @injection.content)
          ]))))
  (expression_statement
    (call_expression
      (argument_list
        (comment) @_comment
        [
          (interpreted_string_literal
            (interpreted_string_literal_content) @injection.content)
          (raw_string_literal
            (raw_string_literal_content) @injection.content)
        ])))
]
  (#match? @_comment "^\\/\\*\\s*js\\s*\\*\\/")
  (#set! injection.language "javascript"))

([
  (const_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (var_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (assignment_statement
    left: (expression_list)
    "="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (short_var_declaration
    left: (expression_list)
    ":="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (composite_literal
    body: (literal_value
      (keyed_element
        (comment) @_comment
        value: (literal_element
          [
            (interpreted_string_literal
              (interpreted_string_literal_content) @injection.content)
            (raw_string_literal
              (raw_string_literal_content) @injection.content)
          ]))))
  (expression_statement
    (call_expression
      (argument_list
        (comment) @_comment
        [
          (interpreted_string_literal
            (interpreted_string_literal_content) @injection.content)
          (raw_string_literal
            (raw_string_literal_content) @injection.content)
        ])))
]
  (#match? @_comment "^\\/\\*\\s*css\\s*\\*\\/")
  (#set! injection.language "css"))

([
  (const_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (var_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (assignment_statement
    left: (expression_list)
    "="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (short_var_declaration
    left: (expression_list)
    ":="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (composite_literal
    body: (literal_value
      (keyed_element
        (comment) @_comment
        value: (literal_element
          [
            (interpreted_string_literal
              (interpreted_string_literal_content) @injection.content)
            (raw_string_literal
              (raw_string_literal_content) @injection.content)
          ]))))
  (expression_statement
    (call_expression
      (argument_list
        (comment) @_comment
        [
          (interpreted_string_literal
            (interpreted_string_literal_content) @injection.content)
          (raw_string_literal
            (raw_string_literal_content) @injection.content)
        ])))
]
  (#match? @_comment "^\\/\\*\\s*lua\\s*\\*\\/")
  (#set! injection.language "lua"))

([
  (const_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (var_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (assignment_statement
    left: (expression_list)
    "="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (short_var_declaration
    left: (expression_list)
    ":="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (composite_literal
    body: (literal_value
      (keyed_element
        (comment) @_comment
        value: (literal_element
          [
            (interpreted_string_literal
              (interpreted_string_literal_content) @injection.content)
            (raw_string_literal
              (raw_string_literal_content) @injection.content)
          ]))))
  (expression_statement
    (call_expression
      (argument_list
        (comment) @_comment
        [
          (interpreted_string_literal
            (interpreted_string_literal_content) @injection.content)
          (raw_string_literal
            (raw_string_literal_content) @injection.content)
        ])))
]
  (#match? @_comment "^\\/\\*\\s*bash\\s*\\*\\/")
  (#set! injection.language "bash"))

([
  (const_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (var_spec
    name: (identifier)
    "="
    (comment) @_comment
    value: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (assignment_statement
    left: (expression_list)
    "="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (short_var_declaration
    left: (expression_list)
    ":="
    (comment) @_comment
    right: (expression_list
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  ((comment) @_comment
    value: (literal_element
      [
        (interpreted_string_literal
          (interpreted_string_literal_content) @injection.content)
        (raw_string_literal
          (raw_string_literal_content) @injection.content)
      ]))
  (argument_list
    (comment) @_comment
    [
      (interpreted_string_literal
        (interpreted_string_literal_content) @injection.content)
      (raw_string_literal
        (raw_string_literal_content) @injection.content)
    ])
]
  (#match? @_comment "^\\/\\*\\s*csv\\s*\\*\\/")
  (#set! injection.language "csv"))
