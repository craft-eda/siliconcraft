// `p` is assigned on some paths only; only `r` reads it, only `s` reads `r`, nothing reads `s`.
module comb_unread_chain (input logic c, input logic [3:0] a, output logic [3:0] y);
  logic [3:0] p, r, s;
  always_comb y = a;
  always_comb begin
    if (c) p = a;
  end
  always_comb r = p;
  always_comb s = r;
endmodule
