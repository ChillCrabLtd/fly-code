((class_declaration
  name: (type_identifier) @run
  (inheritance_specifier
    inherits_from: (user_type
      (type_identifier) @_superclass))
  (#eq? @_superclass "XCTestCase")) @_
  (#set! tag swift-test-suite))

((class_declaration
  (inheritance_specifier
    inherits_from: (user_type
      (type_identifier) @_superclass))
  body: (class_body
    (function_declaration
      name: (simple_identifier) @run @_name))
  (#eq? @_superclass "XCTestCase")
  (#match? @_name "^test")) @_
  (#set! tag swift-test))

((function_declaration
  (modifiers
    (attribute
      (user_type
        (type_identifier) @_attribute)))
  name: (simple_identifier) @run
  (#eq? @_attribute "Test")) @_
  (#set! tag swift-test))

((class_declaration
  (modifiers
    (attribute
      (user_type
        (type_identifier) @_attribute)))
  name: (type_identifier) @run
  (#eq? @_attribute "Suite")) @_
  (#set! tag swift-test-suite))
