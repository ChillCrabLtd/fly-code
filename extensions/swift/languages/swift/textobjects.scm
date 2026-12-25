(function_declaration
  body: (_
    "{"
    (_)* @function.inside
    "}")) @function.around

(init_declaration
  body: (_
    "{"
    (_)* @function.inside
    "}")) @function.around

(deinit_declaration
  body: (_
    "{"
    (_)* @function.inside
    "}")) @function.around

(protocol_function_declaration) @function.around

(class_declaration
  body: (_
    "{"
    (_)* @class.inside
    "}")) @class.around

(protocol_declaration
  body: (_
    "{"
    (_)* @class.inside
    "}")) @class.around

[
  (comment)
  (multiline_comment)
]+ @comment.around
