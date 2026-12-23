[
  (call_expression)
  (assignment_expression)
  (member_expression)
  (lexical_declaration)
  (variable_declaration)
  (assignment_expression)
] @indent

(if_statement
  consequence: (statement_block)? @end) @indent

(else_clause
  (statement_block)? @end) @indent

(for_statement
  body: (statement_block)? @end) @indent

(for_in_statement
  body: (statement_block)? @end) @indent

(while_statement
  body: (statement_block)? @end) @indent

(_
  "["
  "]" @end) @indent

(_
  "<"
  ">" @end) @indent

(_
  "{"
  "}" @end) @indent

(_
  "("
  ")" @end) @indent

(jsx_opening_element
  ">" @end) @indent

(jsx_element
  (jsx_opening_element) @start
  (jsx_closing_element)? @end) @indent
