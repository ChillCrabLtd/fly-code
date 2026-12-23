(parameter_declaration
  declarator: (identifier) @debug-variable)

(parameter_declaration
  declarator: (pointer_declarator
    declarator: (identifier) @debug-variable))

(parameter_declaration
  declarator: (reference_declarator
    (identifier) @debug-variable))

(declaration
  declarator: (init_declarator
    declarator: (identifier) @debug-variable))

(declaration
  declarator: (init_declarator
    declarator: (pointer_declarator
      declarator: (identifier) @debug-variable)))

(declaration
  declarator: (init_declarator
    declarator: (reference_declarator
      (identifier) @debug-variable)))

(for_statement
  initializer: (declaration
    declarator: (init_declarator
      declarator: (identifier) @debug-variable)))

(for_range_loop
  declarator: (identifier) @debug-variable)

(for_range_loop
  declarator: (reference_declarator
    (identifier) @debug-variable))

(binary_expression
  left: (identifier) @debug-variable
  (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$"))

(binary_expression
  right: (identifier) @debug-variable
  (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$"))

(unary_expression
  argument: (identifier) @debug-variable
  (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$"))

(update_expression
  argument: (identifier) @debug-variable
  (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$"))

(assignment_expression
  left: (identifier) @debug-variable)

(return_statement
  (identifier) @debug-variable
  (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$"))

(parenthesized_expression
  (identifier) @debug-variable
  (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$"))

(field_expression
  argument: (identifier) @debug-variable
  (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$"))

(subscript_expression
  argument: (identifier) @debug-variable
  (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$"))

(subscript_expression
  (subscript_argument_list
    (identifier) @debug-variable
    (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$")))

(call_expression
  arguments: (argument_list
    (identifier) @debug-variable
    (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$")))

(conditional_expression
  condition: (identifier) @debug-variable
  (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$"))

(conditional_expression
  consequence: (identifier) @debug-variable
  (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$"))

(conditional_expression
  alternative: (identifier) @debug-variable
  (#not-match? @debug-variable "^[A-Z_][A-Z_0-9]*$"))

(this) @debug-variable

(lambda_capture_specifier
  (identifier) @debug-variable)

(compound_statement) @debug-scope

(function_definition) @debug-scope
