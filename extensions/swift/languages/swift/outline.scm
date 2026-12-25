[
  (comment)
  (multiline_comment)
] @annotation

(attribute) @annotation

(class_declaration
  (modifiers
    [
      (visibility_modifier)
      (inheritance_modifier)
    ]* @context)?
  declaration_kind: _ @context
  name: (_) @name) @item

(protocol_declaration
  (modifiers
    (visibility_modifier) @context)?
  "protocol" @context
  name: (_) @name) @item

(typealias_declaration
  "typealias" @context
  name: (type_identifier) @name) @item

(associatedtype_declaration
  "associatedtype" @context
  name: (_) @name) @item

(enum_entry
  "case" @context
  name: (simple_identifier) @name @item)

(function_declaration
  (modifiers
    [
      (visibility_modifier)
      (member_modifier)
      (property_modifier)
    ]* @context)?
  "func" @context
  .
  name: (_) @name) @item

(protocol_function_declaration
  "func" @context
  .
  name: (_) @name) @item

(init_declaration
  "init" @name) @item

(deinit_declaration
  "deinit" @name) @item

(subscript_declaration
  "subscript" @name) @item

(source_file
  (property_declaration
    (value_binding_pattern) @context
    name: (pattern
      bound_identifier: (simple_identifier) @name)) @item)

(class_body
  (property_declaration
    (modifiers
      [
        (visibility_modifier)
        (property_modifier)
      ]* @context)?
    (value_binding_pattern) @context
    name: (pattern
      bound_identifier: (simple_identifier) @name)) @item)

(enum_class_body
  (property_declaration
    (value_binding_pattern) @context
    name: (pattern
      bound_identifier: (simple_identifier) @name)) @item)

(protocol_property_declaration
  name: (pattern
    (value_binding_pattern) @context
    bound_identifier: (simple_identifier) @name)) @item
