(method_declaration
  body: (block
    "{"
    (_)* @function.inside
    "}")) @function.around

(constructor_declaration
  body: (constructor_body
    "{"
    (_)* @function.inside
    "}")) @function.around

(compact_constructor_declaration) @function.around

(method_declaration) @function.around

(class_declaration
  body: (_
    "{"
    (_)* @class.inside
    "}")) @class.around

(interface_declaration
  body: (_
    "{"
    (_)* @class.inside
    "}")) @class.around

(enum_declaration
  body: (_
    "{"
    (_)* @class.inside
    "}")) @class.around

(record_declaration
  body: (_
    "{"
    (_)* @class.inside
    "}")) @class.around

[
  (line_comment)
  (block_comment)
]+ @comment.around
