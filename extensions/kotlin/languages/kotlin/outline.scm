[
  (line_comment)
  (multiline_comment)
] @annotation

(annotation) @annotation

(class_declaration
  (modifiers
    [
      (visibility_modifier)
      (class_modifier)
      (inheritance_modifier)
    ]* @context)?
  "enum"? @context
  [
    "class"
    "interface"
  ] @context
  .
  (type_identifier) @name) @item

(object_declaration
  "object" @context
  (type_identifier) @name) @item

(companion_object
  "companion" @context
  "object" @name) @item

(type_alias
  "typealias" @context
  (type_identifier) @name) @item

(enum_entry
  (simple_identifier) @name) @item

(function_declaration
  (modifiers
    [
      (visibility_modifier)
      (member_modifier)
      (function_modifier)
      (inheritance_modifier)
    ]* @context)?
  "fun" @context
  (simple_identifier) @name
  .
  (function_value_parameters)) @item

(secondary_constructor
  "constructor" @name) @item

(anonymous_initializer
  "init" @name) @item

(source_file
  (property_declaration
    (binding_pattern_kind) @context
    (variable_declaration
      .
      (simple_identifier) @name)) @item)

(class_body
  (property_declaration
    (modifiers
      [
        (visibility_modifier)
        (member_modifier)
        (property_modifier)
      ]* @context)?
    (binding_pattern_kind) @context
    (variable_declaration
      .
      (simple_identifier) @name)) @item)

(enum_class_body
  (property_declaration
    (binding_pattern_kind) @context
    (variable_declaration
      .
      (simple_identifier) @name)) @item)
