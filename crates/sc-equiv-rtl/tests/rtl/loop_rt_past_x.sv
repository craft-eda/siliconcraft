// The iterations of a loop whose condition is x that lie past the end of the vector write nothing
// (IEEE 1800-2023 11.5.1), so they put no x on its elements. `h` is x where `en` is 0.
module loop_rt_past_x (
  input  logic       en,
  input  logic [1:0] b,
  output logic [1:0] z,
  output logic [4:0] y
);
  logic [1:0] h;
  assign h = en ? b : 2'bxx;
  always_comb begin
    z = 2'b11;
    y = 5'b11111;
    for (int i = 0; i <= h; i++) begin
      z[i] = (i < 2);
      y[i*2 +: 2] = {1'(i < 2), 1'b1};
    end
  end
endmodule
