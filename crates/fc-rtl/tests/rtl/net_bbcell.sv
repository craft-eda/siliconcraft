// A library cell that the RTL instantiates by its name: no source defines `MEM8`, so the
// instance is the cell of the Liberty library, with its clock pin on the clock of the run.
module net_bbcell (
  input logic clk_i,
  input logic en_i,
  input logic [7:0] d_i,
  output logic [7:0] q_o
);
  MEM8 wide (.clk(clk_i), .en(en_i), .d(d_i), .q(q_o));
endmodule
