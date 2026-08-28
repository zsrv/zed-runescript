; Variables
(identifier) @variable

(local_variable
  "$" @variable)

(game_variable
  [
    "%"
    ".%"
  ] @variable.special)

(game_variable
  name: (identifier) @variable.special)

(constant_variable
  "^" @constant)

(constant_variable
  name: (identifier) @constant)

(parameter
  (local_variable
    name: (identifier) @variable.parameter))

; Scripts
(script
  trigger: (identifier) @keyword
  subject: (identifier) @function)

; Calls
(call
  [
    "~"
    "@"
  ]? @function
  callee: (identifier) @function)

; Literals
((literal) @boolean
  (#any-of? @boolean "true" "false"))

(literal
  "null" @constant.builtin)

(integer_literal) @number

(coord_literal) @number

(comment) @comment

[
  (string_fragment)
  "\""
] @string

(escape_sequence) @string.escape

(string_interpolation
  [
    "<"
    ">"
  ] @punctuation.special)

(string_tag) @punctuation.special

; Types
(type) @type

(parameter_type) @type

; Tokens
[
  ";"
  ":"
  ","
] @punctuation.delimiter

[
  "("
  ")"
  "{"
  "}"
] @punctuation.bracket

[
  "["
  "]"
] @punctuation.special

[
  "*"
  "/"
  "+"
  "-"
  "&"
  "|"
  ">"
  ">="
  "<"
  "<="
  "="
  "!"
] @operator

(arithmetic
  "%" @operator)

[
  (def_type_keyword)
  (switch_type_keyword)
] @keyword

[
  "return"
  "while"
  "default"
  "if"
  "else"
  "case"
  "calc"
] @keyword
