// Minimal line-oriented grammar for LostCity config files
// (.obj, .loc, .npc, .enum, .varp, ..., .constant, .if, .flo, .pack).
//
// Shape: `[section]` headers, `key=value,value,...` properties,
// line and block comments. Values are single opaque tokens;
// classification (number/coord/boolean/constant) happens in
// highlight queries via #match?.
module.exports = grammar({
  name: 'confscript',

  extras: $ => [/[ \t\r\n]/, $.comment],

  rules: {
    source_file: $ => repeat(choice($.section, $.property)),

    section: $ => seq('[', field('name', $.identifier), ']'),

    property: $ => seq(
      field('key', $.identifier),
      '=',
      field('value', $.values),
    ),

    values: $ => seq($.value, repeat(seq(',', $.value))),

    // Anything up to a comma, newline, '=' or comment start.
    // A single '/' is allowed (e.g. "1/2") but '//' ends the token.
    value: $ => token(/([^,\n\/=]|\/[^\/\n=])+/),

    identifier: $ => /\^?[A-Za-z0-9_+.:]+/,

    comment: $ => token(choice(
      seq('//', /[^\n]*/),
      seq('/*', /[^*]*\*+([^/*][^*]*\*+)*/, '/'),
    )),
  },
});
