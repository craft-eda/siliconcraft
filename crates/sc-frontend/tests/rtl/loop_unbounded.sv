// A loop whose condition has no constant part and no compare with a value narrower than the
// compare has no static bound and cannot be unrolled.
module loop_unbounded (
    input  logic [7:0] a,
    input  logic       en,
    output logic [7:0] y
);
  always_comb begin
    y = '0;
    for (logic [7:0] i = 0; i < a; i++) begin
      y = y + 8'd1;
    end
  end
endmodule
