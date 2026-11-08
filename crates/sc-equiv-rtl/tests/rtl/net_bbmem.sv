// Memories that the RTL declares as empty modules, for the `black_boxes` of `equiv.netlist`. With
// the entries of the tests `wide` is a cell of 8 bits and `narrow` one of 4 bits.
module net_bbmem_ram #(
  parameter int unsigned N = 32'd4,
  parameter Sim = "none"
) (
  input logic clk,
  input logic en,
  input logic [N-1:0] d,
  output logic [N-1:0] q
);
endmodule

module net_bbmem (
  input logic clk_i,
  input logic en_i,
  input logic [7:0] d_i,
  output logic [7:0] q_o,
  output logic [3:0] w_o
);
  net_bbmem_ram #(.N(32'd8)) wide (.clk(clk_i), .en(en_i), .d(d_i), .q(q_o));
  net_bbmem_ram #(.N(32'd4), .Sim("x")) narrow (.clk(clk_i), .en(en_i), .d(d_i[3:0]), .q(w_o));
endmodule
