("(" @open
  ")" @close)

("[" @open
  "]" @close)

("{" @open
  "}" @close)

((string_literal) @open @close
  (#set! rainbow.exclude))
