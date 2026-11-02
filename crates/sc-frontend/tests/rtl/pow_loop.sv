// `**` with a signed loop variable as the exponent, as in a part select of a result vector
// (the shape of the SIMD lane multiplier), and with computed exponents of a narrow type.
module pow_loop (
    input  logic [31:0] m,
    input  logic [1:0]  sew,
    input  logic [2:0]  n,
    input  logic signed [2:0] s,
    input  logic [3:0]  a,
    input  int          big,
    output logic [7:0]  y,
    output logic [3:0]  p,
    output logic [3:0]  q,
    output logic [3:0]  r,
    output logic [3:0]  r2
);
  always_comb begin
    y = m[7:0];
    for (int i = 0; i < 3; i++)
      if (sew == 2'(i))
        y = m[8*(2**i) +: 8];
  end
  assign p = a ** n;
  assign q = a ** s;
  assign r = a ** big;
  assign r2 = 4'(2 ** big);
endmodule
