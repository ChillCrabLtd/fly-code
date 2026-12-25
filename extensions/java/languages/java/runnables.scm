((method_declaration
  (modifiers
    [
      (marker_annotation
        name: (identifier) @_annotation)
      (annotation
        name: (identifier) @_annotation)
    ])
  name: (identifier) @run
  (#match? @_annotation "Test$")) @_
  (#set! tag java-test))

((class_declaration
  name: (identifier) @run
  body: (class_body
    (method_declaration
      (modifiers
        [
          (marker_annotation
            name: (identifier) @_annotation)
          (annotation
            name: (identifier) @_annotation)
        ])))
  (#match? @_annotation "Test$")) @_
  (#set! tag java-test-class))

((method_declaration
  (modifiers
    "public"
    "static")
  type: (void_type)
  name: (identifier) @run
  (#eq? @run "main")) @_
  (#set! tag java-main))
