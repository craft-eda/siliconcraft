// A region that starts in one module and ends in the next takes the end of the first and the
// start of the second out of the text: the text that is left is not two modules.
module translate_off_modules (
    input  logic a,
    output logic y
);
  assign y = a;
  // pragma translate_off
endmodule

module translate_off_other (
    input  logic b,
    output logic z
);
  // pragma translate_on
  assign z = b;
endmodule
