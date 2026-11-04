// As comb_unread_chain, but an output reads the end of the chain.
module comb_unread_chain_read (input logic c, input logic [3:0] a, output logic [3:0] y);
  logic [3:0] p, r, s;
  always_comb begin
    if (c) p = a;
  end
  always_comb r = p;
  always_comb s = r;
  always_comb y = s;
endmodule
