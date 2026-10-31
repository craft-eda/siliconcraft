// Nonblocking writes: a read in the block sees the old value, so n is not a known constant.
module loop_nb;
  always_comb begin
    logic [3:0] y;
    logic [3:0] a;
    logic [1:0] n;
    n <= 2'd2;
    y <= 4'd0;
    foreach (a[m]) if (n == 2'd2) y[m] <= 1'b1;
  end
endmodule
