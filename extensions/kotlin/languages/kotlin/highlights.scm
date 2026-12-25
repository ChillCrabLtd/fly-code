(simple_identifier) @variable

((simple_identifier) @variable.special
  (#any-of? @variable.special "it" "field"))

[
  (this_expression)
  (super_expression)
] @variable.special

(type_identifier) @type

((type_identifier) @type.builtin
  (#any-of? @type.builtin
    "Any" "Array" "Boolean" "Byte" "Char" "Double" "Float" "Int" "List" "Long" "Map" "MutableList"
    "MutableMap" "MutableSet" "Nothing" "Set" "Short" "String" "UByte" "UInt" "ULong" "UShort"
    "Unit"))

(package_header
  (identifier
    (simple_identifier) @namespace))

(import_header
  (identifier
    (simple_identifier) @namespace))

(class_parameter
  (simple_identifier) @property)

(class_body
  (property_declaration
    (variable_declaration
      (simple_identifier) @property)))

(navigation_suffix
  (simple_identifier) @property)

(enum_entry
  (simple_identifier) @variant)

((simple_identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9_]+$"))

(parameter
  (simple_identifier) @variable.parameter)

(parameter_with_optional_type
  (simple_identifier) @variable.parameter)

(lambda_parameters
  (variable_declaration
    (simple_identifier) @variable.parameter))

(value_argument
  .
  (simple_identifier) @variable.parameter
  .
  "=")

(function_declaration
  (simple_identifier) @function)

(call_expression
  .
  (simple_identifier) @function.call)

((call_expression
  .
  (simple_identifier) @type)
  (#match? @type "^[A-Z]"))

(call_expression
  .
  (navigation_expression
    (navigation_suffix
      (simple_identifier) @function.method.call)))

((navigation_expression
  .
  (simple_identifier) @type)
  (#match? @type "^[A-Z][a-zA-Z0-9]*[a-z]"))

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
  "!=="
  "="
  "=="
  "==="
  ">"
  ">="
  "<"
  "<="
  "||"
  "&&"
  "+"
  "++"
  "+="
  "-"
  "--"
  "-="
  "*"
  "*="
  "/"
  "/="
  "%"
  "%="
  "?."
  "?:"
  "!!"
  ".."
  "->"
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
  "!in"
  "!is"
  "as"
  "as?"
  "by"
  "class"
  "companion"
  "constructor"
  "enum"
  "fun"
  "get"
  "import"
  "in"
  "init"
  "interface"
  "is"
  "object"
  "package"
  "set"
  "typealias"
  "val"
  "var"
  "where"
  (class_modifier)
  (function_modifier)
  (inheritance_modifier)
  (member_modifier)
  (parameter_modifier)
  (platform_modifier)
  (property_modifier)
  (reification_modifier)
  (variance_modifier)
  (visibility_modifier)
] @keyword

[
  "catch"
  "do"
  "else"
  "finally"
  "for"
  "if"
  "try"
  "when"
  "while"
] @keyword.control

(jump_expression
  [
    "break"
    "break@"
    "continue"
    "continue@"
    "return"
    "return@"
    "throw"
  ] @keyword.control)

(annotation
  "@" @attribute
  (use_site_target)? @attribute)

(annotation
  (user_type
    (type_identifier) @attribute))

(annotation
  (constructor_invocation
    (user_type
      (type_identifier) @attribute)))

(file_annotation
  [
    "@"
    "file"
    ":"
  ] @attribute)

(file_annotation
  (user_type
    (type_identifier) @attribute))

(file_annotation
  (constructor_invocation
    (user_type
      (type_identifier) @attribute)))

(label) @label

[
  (line_comment)
  (multiline_comment)
  (shebang_line)
] @comment

((multiline_comment) @comment.doc
  (#match? @comment.doc "^/[*][*][^*]"))

[
  (character_literal)
  (string_literal)
] @string

(character_escape_seq) @string.escape

(string_literal
  "$" @punctuation.special
  (interpolated_identifier) @variable)

(string_literal
  "${" @punctuation.special
  (interpolated_expression) @embedded
  "}" @punctuation.special)

[
  (bin_literal)
  (hex_literal)
  (integer_literal)
  (long_literal)
  (real_literal)
  (unsigned_literal)
] @number

(boolean_literal) @boolean

"null" @constant.builtin
