((function_declaration
  (modifiers
    (annotation
      (user_type
        (type_identifier) @_annotation)))
  (simple_identifier) @run
  (#match? @_annotation "Test$")) @_
  (#set! tag kotlin-test))

((class_declaration
  (type_identifier) @run
  (class_body
    (function_declaration
      (modifiers
        (annotation
          (user_type
            (type_identifier) @_annotation))))
    (#match? @_annotation "Test$"))) @_
  (#set! tag kotlin-test-class))
