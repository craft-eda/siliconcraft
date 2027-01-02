// A two-state condition, a defined condition, and a four-state target with an x condition.
module comb_two_ok (input logic a, output bit [3:0] y, z, output logic [3:0] f);
  bit c;
  logic cx;
  assign c = a;
  assign cx = 1'bx;
  always_comb begin
    if (c) y = 4'd1; else y = 4'd2;
  end
  always_comb begin
    if (a) z = 4'd1; else z = 4'd2;
  end
  always_comb begin
    if (cx) f = 4'd1; else f = 4'd2;
  end
endmodule
