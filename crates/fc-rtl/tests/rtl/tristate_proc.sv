// A procedural assignment of z to a variable.
module tristate_proc (
    input  logic       en,
    input  logic [3:0] a,
    output logic [3:0] v
);
  always_comb v = en ? a : 4'bzzzz;
endmodule
