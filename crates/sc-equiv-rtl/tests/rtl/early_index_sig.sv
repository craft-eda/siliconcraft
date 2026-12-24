// The index is a signal, so the read may see a bit that the block assigns later.
module early_index_sig (input logic [1:0] i, input logic [3:0] a, output logic [3:0] y, z);
  always_comb begin
    y = {3'b000, z[i]};
    z = a;
  end
endmodule
