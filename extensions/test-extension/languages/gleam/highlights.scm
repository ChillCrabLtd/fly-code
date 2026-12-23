(module_comment) @comment

(statement_comment) @comment

(comment) @comment

(constant
  name: (identifier) @constant)

(identifier) @variable

(discard) @comment.unused

(module) @module

(import
  alias: (identifier) @module)

(remote_type_identifier
  module: (identifier) @module)

(remote_constructor_name
  module: (identifier) @module)

((field_access
  record: (identifier) @module
  field: (label) @function)
  (#is-not? local))

(unqualified_import
  (identifier) @function)

(unqualified_import
  "type"
  (type_identifier) @type)

(unqualified_import
  (type_identifier) @constructor)

(function
  name: (identifier) @function)

(external_function
  name: (identifier) @function)

(function_parameter
  name: (identifier) @variable.parameter)

((function_call
  function: (identifier) @function)
  (#is-not? local))

((binary_expression
  operator: "|>"
  right: (identifier) @function)
  (#is-not? local))

(label) @property

(tuple_access
  index: (integer) @property)

(attribute
  "@" @attribute
  name: (identifier) @attribute)

(attribute_value
  (identifier) @constant)

(remote_type_identifier) @type

(type_identifier) @type

(constructor_name) @constructor

(string) @string

((escape_sequence) @warning
  (#eq? @warning "\\e"))

(escape_sequence) @string.escape

(bit_string_segment_option) @function.builtin

(integer) @number

(float) @number

((identifier) @warning
  (#match? @warning "^(auto|delegate|derive|else|implement|macro|test|echo)$"))

[
  (visibility_modifier)
  (opacity_modifier)
  "as"
  "assert"
  "case"
  "const"
  "external"
  "fn"
  "if"
  "import"
  "let"
  "panic"
  "todo"
  "type"
  "use"
] @keyword

(binary_expression
  operator: _ @operator)

(boolean_negation
  "!" @operator)

(integer_negation
  "-" @operator)

[
  "("
  ")"
  "["
  "]"
  "{"
  "}"
  "<<"
  ">>"
] @punctuation.bracket

[
  "."
  ","
  ":"
  "#"
  "="
  "->"
  ".."
  "-"
  "<-"
] @punctuation.delimiter
