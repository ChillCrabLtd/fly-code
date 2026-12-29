(pair
  [
    (bare_key)
    (quoted_key)
    (dotted_key)
  ] @property)

(table
  [
    (bare_key)
    (quoted_key)
    (dotted_key)
  ] @type)

(table_array_element
  [
    (bare_key)
    (quoted_key)
    (dotted_key)
  ] @type)

(comment) @comment

(string) @string

(escape_sequence) @string.escape

(boolean) @boolean

[
  (integer)
  (float)
] @number

[
  (offset_date_time)
  (local_date_time)
  (local_date)
  (local_time)
] @string.special

"=" @operator

[
  "."
  ","
] @punctuation.delimiter

[
  "["
  "]"
  "[["
  "]]"
  "{"
  "}"
] @punctuation.bracket
