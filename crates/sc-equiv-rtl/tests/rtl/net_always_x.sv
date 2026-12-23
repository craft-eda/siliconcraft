// The gold of the netlist run tests of an output that is never compared: `q_q` stores an x in
// every clock, so `y_o` is x from the first compared step on. `z_o` is plain logic.
module net_always_x (input logic clk_i, input logic rst_ni, input logic d_i,
                     output logic y_o, output logic z_o);
  logic q_q;
  always_ff @(posedge clk_i) q_q <= 1'bx;
  assign y_o = q_q ^ d_i;
  assign z_o = ~d_i;
endmodule
