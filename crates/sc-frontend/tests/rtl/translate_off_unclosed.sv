// A region with no end comment reaches the end of the file: slang's error `UnclosedTranslateOff`.
module translate_off_unclosed (
    input  logic a,
    output logic y
);
  assign y = a;
  // pragma translate_off
  logic dead;
endmodule
