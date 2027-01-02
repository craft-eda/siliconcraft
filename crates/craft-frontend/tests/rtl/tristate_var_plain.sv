// A plain output that is a variable, assigned from a net that can be z, feeds one of two
// tri-state drivers of a bus: a variable is never z, so the drivers merge.
module pass (
    input  logic [3:0] d,
    output logic [3:0] q
);
  assign q = d;
endmodule

module tristate_var_plain (
    input  logic       ea,
    input  logic       eb,
    input  logic [3:0] x,
    output wire  [3:0] bus
);
  wire [3:0] b, q;
  pass r (.d(b), .q(q));
  assign bus = ea ? q : 'z;
  assign bus = eb ? x : 'z;
endmodule
