// Two drivers of one net, one of them weak: the strengths decide (IEEE 1800-2023 28.12).
module strength_two (
    input  logic en,
    input  logic d,
    output wire  y
);
  assign (weak0, weak1) y = 1'b1;
  assign y = en ? d : 1'bz;
endmodule
