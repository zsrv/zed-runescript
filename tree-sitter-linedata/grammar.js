// Flat tokenizer for line-oriented data files (.jm2 maps, .order pack
// order, .opt image options). No line structure — it only classifies
// tokens for highlighting; any input is valid.
module.exports = grammar({
  name: 'linedata',
  extras: $ => [/[ \t\r\n]/, $.comment],
  rules: {
    source_file: $ => repeat(choice($.divider, $.size, $.number, $.word, ':', ',', '=', '/')),
    divider: $ => /={4,}/,
    size: $ => /\d+x\d+/,
    number: $ => /-?\d+/,
    word: $ => /[^ \t\r\n:,=\/]+/,
    comment: $ => token(choice(
      seq('//', /[^\n]*/),
      seq('/*', /[^*]*\*+([^/*][^*]*\*+)*/, '/'),
    )),
  },
});
