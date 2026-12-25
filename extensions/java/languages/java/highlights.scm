(identifier) @variable

(type_identifier) @type

[
  (boolean_type)
  (floating_point_type)
  (integral_type)
  (void_type)
] @type.builtin

(class_declaration
  name: (identifier) @type)

(interface_declaration
  name: (identifier) @type)

(annotation_type_declaration
  name: (identifier) @type)

(enum_declaration
  name: (identifier) @type)

(record_declaration
  name: (identifier) @type)

(constructor_declaration
  name: (identifier) @constructor)

(compact_constructor_declaration
  name: (identifier) @constructor)

(package_declaration
  [
    (identifier) @namespace
    (scoped_identifier
      (identifier) @namespace)
  ])

(field_access
  field: (identifier) @property)

(field_declaration
  declarator: (variable_declarator
    name: (identifier) @property))

(formal_parameter
  name: (identifier) @variable.parameter)

(spread_parameter
  (variable_declarator
    name: (identifier) @variable.parameter))

(catch_formal_parameter
  name: (identifier) @variable.parameter)

(lambda_expression
  parameters: (identifier) @variable.parameter)

(inferred_parameters
  (identifier) @variable.parameter)

(enum_constant
  name: (identifier) @variant)

((field_access
  object: (identifier) @type)
  (#match? @type "^[A-Z]"))

((method_invocation
  object: (identifier) @type)
  (#match? @type "^[A-Z]"))

((method_reference
  .
  (identifier) @type)
  (#match? @type "^[A-Z]"))

((scoped_identifier
  name: (identifier) @type)
  (#match? @type "^[A-Z]"))

((identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9_]+$"))

(method_declaration
  name: (identifier) @function)

(annotation_type_element_declaration
  name: (identifier) @function)

(method_invocation
  name: (identifier) @function.method.call)

[
  (this)
  (super)
] @variable.special

[
  "."
  ","
  ";"
  ":"
  "::"
] @punctuation.delimiter

[
  "("
  ")"
  "["
  "]"
  "{"
  "}"
] @punctuation.bracket

[
  "!"
  "!="
  "%"
  "%="
  "&"
  "&&"
  "&="
  "*"
  "*="
  "+"
  "++"
  "+="
  "-"
  "--"
  "-="
  "->"
  "/"
  "/="
  "<"
  "<<"
  "<<="
  "<="
  "="
  "=="
  ">"
  ">="
  ">>"
  ">>="
  ">>>"
  ">>>="
  "?"
  "^"
  "^="
  "|"
  "|="
  "||"
  "~"
  "..."
] @operator

(type_arguments
  [
    "<"
    ">"
  ] @punctuation.bracket)

(type_parameters
  [
    "<"
    ">"
  ] @punctuation.bracket)

[
  "@interface"
  "abstract"
  "class"
  "enum"
  "exports"
  "extends"
  "final"
  "implements"
  "import"
  "instanceof"
  "interface"
  "module"
  "native"
  "new"
  "non-sealed"
  "open"
  "opens"
  "package"
  "permits"
  "private"
  "protected"
  "provides"
  "public"
  "record"
  "requires"
  "sealed"
  "static"
  "strictfp"
  "synchronized"
  "throws"
  "to"
  "transient"
  "transitive"
  "uses"
  "volatile"
  "with"
] @keyword

[
  "assert"
  "break"
  "case"
  "catch"
  "continue"
  "default"
  "do"
  "else"
  "finally"
  "for"
  "if"
  "return"
  "switch"
  "throw"
  "try"
  "when"
  "while"
  "yield"
] @keyword.control

(annotation
  "@" @attribute
  name: (_) @attribute)

(marker_annotation
  "@" @attribute
  name: (_) @attribute)

[
  (block_comment)
  (line_comment)
] @comment

((block_comment) @comment.doc
  (#match? @comment.doc "^/[*][*][^*]"))

[
  (character_literal)
  (string_literal)
] @string

(escape_sequence) @string.escape

[
  (binary_integer_literal)
  (decimal_floating_point_literal)
  (decimal_integer_literal)
  (hex_floating_point_literal)
  (hex_integer_literal)
  (octal_integer_literal)
] @number

[
  (false)
  (true)
] @boolean

(null_literal) @constant.builtin
