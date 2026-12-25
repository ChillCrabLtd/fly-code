[
  (comment)
  (marginalia)
] @annotation

(create_table
  (keyword_create) @context
  (keyword_table) @context
  (object_reference) @name) @item

(create_view
  (keyword_create) @context
  (keyword_view) @context
  (object_reference) @name) @item

(create_materialized_view
  (keyword_create) @context
  (keyword_view) @context
  (object_reference) @name) @item

(create_function
  (keyword_create) @context
  (keyword_function) @context
  (object_reference) @name) @item

(create_trigger
  (keyword_create) @context
  (keyword_trigger) @context
  (object_reference) @name) @item

(create_type
  (keyword_create) @context
  (keyword_type) @context
  (object_reference) @name) @item

(create_sequence
  (keyword_create) @context
  (keyword_sequence) @context
  (object_reference) @name) @item

(create_index
  (keyword_create) @context
  (keyword_index) @context
  column: (identifier) @name) @item

(create_schema
  (keyword_create) @context
  (keyword_schema) @context
  (identifier) @name) @item

(cte
  .
  (identifier) @name) @item

(column_definition
  name: (_) @name) @item
