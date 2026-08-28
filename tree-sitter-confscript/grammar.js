// Minimal line-oriented grammar for RuneScript config files
// (.obj, .loc, .npc, .enum, .varp, ..., .constant, .if, .flo, .pack).
//
// Shape: `[section]` headers, `key=value,value,...` properties,
// line and block comments. Values are single opaque tokens;
// classification (number/coord/boolean/constant) happens in
// highlight queries via #match?.
//
// The grammar is line-aware on purpose: newlines are NOT extras, they are
// the hidden `_eol` token. Empty values are legal (`^string_empty =`,
// `data=unlock,-1,`), and keeping `\n` a real token is what stops the lexer
// from swallowing the next line's key as the current line's value.
module.exports = grammar({
  name: 'confscript',

  extras: $ => [/[ \t\r]/, $.comment],

  rules: {
    source_file: $ => repeat(choice($.section, $.property, $._eol)),

    section: $ => seq('[', field('name', $.identifier), ']'),

    property: $ => seq(
      field('key', $.identifier),
      '=',
      optional(field('value', $.values)),
    ),

    values: $ => seq($.value, repeat(seq(',', optional($.value)))),

    // Anything up to a comma, newline, or '//' comment start.
    // A single '/' is allowed (e.g. "1/2"); '=' is allowed mid-value.
    value: $ => token(/([^,\n\/]|\/[^\/\n])+/),

    identifier: $ => /\^?[A-Za-z0-9_+.:-]+/,

    comment: $ => token(choice(
      seq('//', /[^\n]*/),
      seq('/*', /[^*]*\*+([^/*][^*]*\*+)*/, '/'),
    )),

    _eol: $ => /\r?\n/,
  },
});
