// if/else, blocking order (IEEE 1800-2023 12.4, 10.4.1) and a constant condition.
module comb_if (
  input logic c, input logic [3:0] a, b,
  output logic [3:0] y, o, k
);
  always_comb begin
    if (c) y = a; else y = b;
  end
  // blocking order: the read of t sees the earlier write
  always_comb begin
    logic [3:0] t;
    t = a;
    t = t + 4'd1;
    o = t;
  end
  // a dead branch that reads its own target is no loop and no latch
  always_comb begin
    if (1'b0) k = k + b;
    else k = b;
  end
endmodule
