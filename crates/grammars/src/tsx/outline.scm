(internal_module
  "namespace" @context
  name: (_) @name) @item

(enum_declaration
  "enum" @context
  name: (_) @name) @item

(type_alias_declaration
  "type" @context
  name: (_) @name) @item

(function_declaration
  "async"? @context
  "function" @context
  name: (_) @name
  parameters: (formal_parameters
    "(" @context
    ")" @context)) @item

(generator_function_declaration
  "async"? @context
  "function" @context
  "*" @context
  name: (_) @name
  parameters: (formal_parameters
    "(" @context
    ")" @context)) @item

(interface_declaration
  "interface" @context
  name: (_) @name) @item

(export_statement
  (lexical_declaration
    [
      "let"
      "const"
    ] @context
    (variable_declarator
      name: (identifier) @name) @item))

(export_statement
  (lexical_declaration
    [
      "let"
      "const"
    ] @context
    (variable_declarator
      name: (array_pattern
        [
          (identifier) @name @item
          (assignment_pattern
            left: (identifier) @name @item)
          (rest_pattern
            (identifier) @name @item)
        ]))))

(export_statement
  (lexical_declaration
    [
      "let"
      "const"
    ] @context
    (variable_declarator
      name: (object_pattern
        [
          (shorthand_property_identifier_pattern) @name @item
          (pair_pattern
            value: (identifier) @name @item)
          (pair_pattern
            value: (assignment_pattern
              left: (identifier) @name @item))
          (rest_pattern
            (identifier) @name @item)
        ]))))

(program
  (lexical_declaration
    [
      "let"
      "const"
    ] @context
    (variable_declarator
      name: (identifier) @name) @item))

(program
  (lexical_declaration
    [
      "let"
      "const"
    ] @context
    (variable_declarator
      name: (array_pattern
        [
          (identifier) @name @item
          (assignment_pattern
            left: (identifier) @name @item)
          (rest_pattern
            (identifier) @name @item)
        ]))))

(program
  (lexical_declaration
    [
      "let"
      "const"
    ] @context
    (variable_declarator
      name: (object_pattern
        [
          (shorthand_property_identifier_pattern) @name @item
          (pair_pattern
            value: (identifier) @name @item)
          (pair_pattern
            value: (assignment_pattern
              left: (identifier) @name @item))
          (rest_pattern
            (identifier) @name @item)
        ]))))

(class_declaration
  "class" @context
  name: (_) @name) @item

(abstract_class_declaration
  "abstract" @context
  "class" @context
  name: (_) @name) @item

(class_body
  (method_definition
    [
      "get"
      "set"
      "async"
      "*"
      "readonly"
      "static"
      (override_modifier)
      (accessibility_modifier)
    ]* @context
    name: (_) @name
    parameters: (formal_parameters
      "(" @context
      ")" @context)) @item)

(object
  (method_definition
    [
      "get"
      "set"
      "async"
      "*"
    ]* @context
    name: (_) @name
    parameters: (formal_parameters
      "(" @context
      ")" @context)) @item)

(public_field_definition
  [
    "declare"
    "readonly"
    "abstract"
    "static"
    (accessibility_modifier)
  ]* @context
  name: (_) @name) @item

((call_expression
  function: [
    (identifier) @_name
    (member_expression
      object: [
        (identifier) @_name
        (member_expression
          object: (identifier) @_name)
      ])
  ] @context
  (#any-of? @_name "it" "test" "describe" "context" "suite")
  arguments: (arguments
    .
    [
      (string
        (string_fragment) @name)
      (identifier) @name
    ]))) @item

((call_expression
  function: (call_expression
    function: (member_expression
      object: [
        (identifier) @_name
        (member_expression
          object: (identifier) @_name)
      ]
      property: (property_identifier) @_property)
    (#any-of? @_name "it" "test" "describe" "context" "suite")
    (#any-of? @_property
      "each"
      "skipIf" "runIf"
      "if" "todoIf"))
  arguments: (arguments
    .
    [
      (string
        (string_fragment) @name)
      (identifier) @name
    ]))) @item

(pair
  key: [
    (property_identifier) @name
    (string
      (string_fragment) @name)
    (number) @name
    (computed_property_name) @name
  ]) @item

(statement_block
  (lexical_declaration
    [
      "let"
      "const"
    ] @context
    (variable_declarator
      name: (identifier) @name) @item))

(statement_block
  (lexical_declaration
    [
      "let"
      "const"
    ] @context
    (variable_declarator
      name: (array_pattern
        [
          (identifier) @name @item
          (assignment_pattern
            left: (identifier) @name @item)
          (rest_pattern
            (identifier) @name @item)
        ]))))

(statement_block
  (lexical_declaration
    [
      "let"
      "const"
    ] @context
    (variable_declarator
      name: (object_pattern
        [
          (shorthand_property_identifier_pattern) @name @item
          (pair_pattern
            value: (identifier) @name @item)
          (pair_pattern
            value: (assignment_pattern
              left: (identifier) @name @item))
          (rest_pattern
            (identifier) @name @item)
        ]))))

(comment) @annotation
