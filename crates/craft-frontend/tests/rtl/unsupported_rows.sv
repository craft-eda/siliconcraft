// Constructs that have a row of their own: a concatenation of unpacked arrays, a cast to an
// unpacked type, a real value in an unpacked array, an event control in the middle of an
// always body.
module unsupported_rows (
    input  logic       clk,
    input  logic [3:0] a,
    input  logic [3:0] b,
    input  logic [7:0] raw,
    output logic [3:0] mid,
    output logic       cat_ok,
    output logic [3:0] cast_lo
);
  typedef logic [3:0] pair_t[2];
  pair_t p, q;
  logic [3:0] cat[4];
  assign p = '{a, b};
  assign cat = {p, q};
  assign cat_ok = cat[0][0];
  assign q = pair_t'(raw);
  assign cast_lo = q[0];

  real r[2];

  always @(posedge clk) begin
    @(negedge clk);
    mid <= a;
  end
endmodule
