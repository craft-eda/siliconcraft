// A memory that the RTL declares as an empty module, for the `black_boxes` of `equiv.netlist`:
// `mem` reads its own output, a loop that only a registered output of the cell breaks; `arr` is
// an instance array of two memories, each taking its slice of the connections (IEEE 1800-2023
// 23.3.3.5).
module net_bbloop_ram #(
  parameter int unsigned N = 32'd4
) (
  input logic clk,
  input logic [N-1:0] d,
  output logic [N-1:0] q
);
endmodule

module net_bbloop (
  input logic clk_i,
  input logic [7:0] d_i,
  output logic [3:0] q_o,
  output logic [7:0] r_o
);
  logic [3:0] q;
  net_bbloop_ram #(.N(32'd4)) mem (.clk(clk_i), .d(q), .q(q));
  assign q_o = q;
  net_bbloop_ram #(.N(32'd4)) arr [1:0] (.clk(clk_i), .d(d_i), .q(r_o));
endmodule
