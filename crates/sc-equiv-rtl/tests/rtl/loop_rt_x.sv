// A loop condition that may be x: `h` is x where `en` is 0.
module loop_rt_x (
  input  logic       en,
  input  logic       b,
  output logic [3:0] y,
  output logic [3:0] z,
  output logic [1:0] k
);
  logic h;
  assign h = en ? b : 1'bx;
  always_comb begin
    y = 4'b0000;
    z = 4'b1111;
    k = 2'd0;
    for (int i = 0; i <= h; i++) begin
      y[i] = 1'b1;
      z[i] = 1'b1;
      k = k + 2'd1;
    end
  end
endmodule
