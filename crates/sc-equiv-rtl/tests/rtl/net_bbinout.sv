// A memory that the RTL declares as an empty module with an inout port, for the `black_boxes`
// of `equiv.netlist`: a cell has inputs and outputs only.
module net_bbinout_ram #(
  parameter int unsigned N = 32'd4
) (
  input logic clk,
  inout wire [N-1:0] d
);
endmodule

module net_bbinout (
  input logic clk_i,
  input wire [3:0] d_i
);
  net_bbinout_ram #(.N(32'd4)) mem (.clk(clk_i), .d(d_i));
endmodule
