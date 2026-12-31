// One step of a divider with four quotient bits, after the 4-bit divider of VeeR EL2: the sums of the
// rest r of sign n, with four more bits a of the dividend, and the multiples of the negated divisor b. The sums have a
// common sign in their last columns, and all their bits are read.
module div #(parameter int W = 32) (
  input  logic clk,
  input  logic [W:0] r, b,
  input  logic [3:0] a,
  input  logic n,
  output logic [3:0] q,
  output logic [W:0] rest);
  logic [W+5:0] e, x, x2, x4, x8;
  logic [W+5:0] s [15:1];
  assign e = {r[W], r, a};
  assign x = {{5{b[W]}}, b};
  assign {x2, x4, x8} = {x << 1, x << 2, x << 3};
  assign s[1]  = e + x;
  assign s[2]  = e + x2;
  assign s[3]  = e + x2 + x;
  assign s[4]  = e + x4;
  assign s[5]  = e + x4 + x;
  assign s[6]  = e + x4 + x2;
  assign s[7]  = e + x4 + x2 + x;
  assign s[8]  = e + x8;
  assign s[9]  = e + x8 + x;
  assign s[10] = e + x8 + x2;
  assign s[11] = e + x8 + x2 + x;
  assign s[12] = e + x8 + x4;
  assign s[13] = e + x8 + x4 + x;
  assign s[14] = e + x8 + x4 + x2;
  assign s[15] = e + x8 + x4 + x2 + x;
  always_ff @(posedge clk) begin
    q <= '0;
    rest <= e[W:0];
    for (int k = 1; k < 16; k++)
      if (s[k][W+5] == n || s[k] == '0) begin
        q <= 4'(k);
        rest <= s[k][W:0];
      end
  end
endmodule
