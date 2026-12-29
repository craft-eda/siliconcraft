// A memory that the RTL declares as an empty module, on a gated clock, for the `black_boxes` of
// `equiv.netlist`.
module net_bbgate_ram (input logic clk, input logic en, input logic [3:0] d, output logic [3:0] q);
endmodule

module net_bbgate (input logic clk_i, input logic on_i, input logic en_i, input logic [3:0] d_i,
                   output logic [3:0] q_o);
  logic on_q, latch_q;
  always_ff @(posedge clk_i) on_q <= on_i;
  always_latch if (!clk_i) latch_q = on_q | en_i;
  net_bbgate_ram mem (.clk(clk_i & latch_q), .en(en_i), .d(d_i), .q(q_o));
endmodule
