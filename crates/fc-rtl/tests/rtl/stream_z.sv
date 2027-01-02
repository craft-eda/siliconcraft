// A z bit in a streaming concatenation is refused, also on a net.
module stream_z (
    input logic [3:0] a,
    output wire [7:0] y
);
  assign y = {<<4{a, 4'b1zz0}};
endmodule
