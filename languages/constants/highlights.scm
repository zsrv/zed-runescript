(comment) @comment

(section
  name: (identifier) @function)

(section
  [
    "["
    "]"
  ] @punctuation.bracket)

(property
  key: (identifier) @property)

"=" @operator

"," @punctuation.delimiter

(value) @string

((value) @number
  (#match? @number "^\\s*-?\\d+\\s*$"))

((value) @number
  (#match? @number "^\\s*\\d+(oz|lb|kg|g)\\s*$"))

((value) @number
  (#match? @number "^\\s*(\\d+_){2,4}\\d+\\s*$"))

((value) @number
  (#match? @number "^\\s*0[xX][0-9a-fA-F]+\\s*$"))

((value) @boolean
  (#match? @boolean "^\\s*(yes|no|true|false)\\s*$"))

((value) @constant
  (#match? @constant "^\\s*\\^"))

; .constant files declare `^name = value`; color the ^-prefixed key
; as a constant instead of a generic property key.
((property
  key: (identifier) @constant)
  (#match? @constant "^\\^"))
