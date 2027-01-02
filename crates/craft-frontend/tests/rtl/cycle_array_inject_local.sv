module cycle_array_inject_local (
  input  logic              s,
  input  logic              in0,
  output logic [1:0][1:0]   a_out,
  output logic [1:0][1:0]   c_out
);
  logic [1:0][1:0] a;
  logic            b;
  always_comb begin
    a[0] = {b, in0};
    a[1] = 2'b00;
    a[s] = {a[0][0], 1'b1};
  end
  assign b = a[1][0];
  assign a_out = a;

  logic [1:0][1:0] c;
  logic            d;
  always_comb begin
    c[0][0] = in0;
    c[0][1] = d;
    c[1][0] = 1'b0;
    c[1][1] = 1'b0;
    c[s][0] = 1'b1;
  end
  assign d = c[1][1];
  assign c_out = c;
endmodule
