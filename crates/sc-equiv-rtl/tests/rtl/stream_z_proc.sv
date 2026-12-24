// A z bit in a streaming concatenation of a procedural assignment is refused.
module stream_z_proc (
    input logic [3:0] a,
    output logic [7:0] y
);
  always_comb y = {<<4{a, {<<{4'b1zz0}}}};
endmodule
