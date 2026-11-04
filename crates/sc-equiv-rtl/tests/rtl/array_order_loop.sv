// A variable of a `for` header that only its initial value writes is written by the block.
module array_order_loop (input bit [3:0] s, output logic [3:0] y);
  always_comb begin
    for (int i = 0, j = 1; i < 4; i++) y[i] = s[i] ^ j[0];
  end
endmodule
