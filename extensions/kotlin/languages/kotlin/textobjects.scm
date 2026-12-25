(function_declaration
  (function_body
    "{"?
    (_)* @function.inside
    "}"?)) @function.around

(secondary_constructor) @function.around

(anonymous_initializer) @function.around

(class_declaration
  [
    (class_body
      "{"
      (_)* @class.inside
      "}")
    (enum_class_body
      "{"
      (_)* @class.inside
      "}")
  ]) @class.around

(object_declaration
  (class_body
    "{"
    (_)* @class.inside
    "}")) @class.around

[
  (line_comment)
  (multiline_comment)
]+ @comment.around
