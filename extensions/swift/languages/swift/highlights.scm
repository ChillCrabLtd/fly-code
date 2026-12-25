(simple_identifier) @variable

(type_identifier) @type

((type_identifier) @type.builtin
  (#any-of? @type.builtin
    "Any" "AnyObject" "Array" "Bool" "Character" "Dictionary" "Double" "Float" "Int" "Int8" "Int16"
    "Int32" "Int64" "Never" "Optional" "Result" "Self" "Set" "String" "UInt" "UInt8" "UInt16"
    "UInt32" "UInt64" "Void"))

[
  (self_expression)
  (super_expression)
] @variable.special

(parameter
  external_name: (simple_identifier) @variable.parameter)

(parameter
  name: (simple_identifier) @variable.parameter)

(lambda_parameter
  name: (simple_identifier) @variable.parameter)

(value_argument
  name: (value_argument_label
    (simple_identifier) @variable.parameter))

(class_body
  (property_declaration
    (pattern
      (simple_identifier) @property)))

(protocol_property_declaration
  (pattern
    (simple_identifier) @property))

(navigation_expression
  (navigation_suffix
    (simple_identifier) @property))

(enum_entry
  name: (simple_identifier) @variant)

((navigation_expression
  (simple_identifier) @type)
  (#match? @type "^[A-Z]"))

(function_declaration
  name: (simple_identifier) @function)

(protocol_function_declaration
  name: (simple_identifier) @function)

(call_expression
  (simple_identifier) @function.call)

((call_expression
  (simple_identifier) @type)
  (#match? @type "^[A-Z]"))

(call_expression
  (navigation_expression
    (navigation_suffix
      (simple_identifier) @function.method.call)))

(call_expression
  (prefix_expression
    (simple_identifier) @function.method.call))

[
  "."
  ";"
  ":"
  ","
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
  "+"
  "-"
  "*"
  "/"
  "%"
  "="
  "+="
  "-="
  "*="
  "/="
  "%="
  "<"
  ">"
  "<<"
  ">>"
  "<="
  ">="
  "++"
  "--"
  "^"
  "&"
  "&&"
  "|"
  "||"
  "~"
  "!="
  "!=="
  "=="
  "==="
  "?"
  "??"
  "->"
  "..<"
  "..."
  (bang)
  (custom_operator)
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
  "actor"
  "any"
  "associatedtype"
  "async"
  "await"
  "class"
  "convenience"
  "deinit"
  "didSet"
  "enum"
  "extension"
  "func"
  "import"
  "indirect"
  "init"
  "let"
  "nonisolated"
  "override"
  "protocol"
  "required"
  "some"
  "struct"
  "subscript"
  "typealias"
  "unowned"
  "var"
  "weak"
  "willSet"
  (as_operator)
  (function_modifier)
  (getter_specifier)
  (inheritance_modifier)
  (member_modifier)
  (modify_specifier)
  (mutation_modifier)
  (parameter_modifier)
  (property_modifier)
  (setter_specifier)
  (throws)
  (visibility_modifier)
  (where_keyword)
] @keyword

(enum_entry
  "case" @keyword)

[
  "break"
  "continue"
  "do"
  "fallthrough"
  "for"
  "guard"
  "if"
  "repeat"
  "return"
  "switch"
  "while"
  (catch_keyword)
  (default_keyword)
  (else)
  (throw_keyword)
  (try_operator)
] @keyword.control

(for_statement
  "in" @keyword.control)

(switch_entry
  "case" @keyword.control)

(lambda_literal
  "in" @keyword)

(attribute
  "@" @attribute
  (user_type
    (type_identifier) @attribute))

[
  (availability_condition)
  (diagnostic)
  (directive)
  (external_macro_definition)
  (playground_literal)
  (special_literal)
] @preproc

(macro_invocation
  "#" @preproc
  (simple_identifier) @preproc)

(statement_label) @label

[
  (comment)
  (multiline_comment)
  (shebang_line)
] @comment

((comment) @comment.doc
  (#match? @comment.doc "^///([^/]|$)"))

((multiline_comment) @comment.doc
  (#match? @comment.doc "^/[*][*][^*]"))

[
  "\""
  "\"\"\""
  (line_str_text)
  (multi_line_str_text)
  (raw_str_end_part)
  (raw_str_part)
] @string

(str_escaped_char) @string.escape

(regex_literal) @string.regex

(line_string_literal
  [
    "\\("
    ")"
  ] @punctuation.special)

(multi_line_string_literal
  [
    "\\("
    ")"
  ] @punctuation.special)

(raw_str_interpolation
  [
    (raw_str_interpolation_start)
    ")"
  ] @punctuation.special)

[
  (bin_literal)
  (hex_literal)
  (integer_literal)
  (oct_literal)
  (real_literal)
] @number

(boolean_literal) @boolean

(nil_literal) @constant.builtin
