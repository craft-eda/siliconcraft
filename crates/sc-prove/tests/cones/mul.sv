// a * b + c: SA and SB say how an operand is extended: 0 unsigned, 1 signed, 2 signed when its mode bit is 1.
// PART = 1 puts a select between the product and the sum, so the product is a word of its own.
module gen #(parameter int A = 16, parameter int B = 16, parameter int SA = 2, parameter int SB = 2,
             parameter int PART = 0) (
  input  logic [A-1:0] a,
  input  logic [B-1:0] b,
  input  logic ma, mb, sel,
  input  logic [A+B+1:0] c, d,
  output logic [A+B+1:0] y);
  localparam int W = A + B + 2;
  logic xa, xb;
  logic signed [W-1:0] ea, eb, p, s;
  assign xa = (SA == 0) ? 1'b0 : (SA == 1) ? a[A-1] : (ma & a[A-1]);
  assign xb = (SB == 0) ? 1'b0 : (SB == 1) ? b[B-1] : (mb & b[B-1]);
  assign ea = {{(W-A){xa}}, a};
  assign eb = {{(W-B){xb}}, b};
  assign p = ea * eb;
  assign s = (PART != 0 && sel) ? $signed(d) : p;
  assign y = s + $signed(c);
endmodule
