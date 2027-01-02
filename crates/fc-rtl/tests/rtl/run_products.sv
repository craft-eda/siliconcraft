// Products whose operands and results are narrower than the context that computes them: a quotient by a power
// of two plus one as a factor, and a product that a difference reads the low bits of.
module run_products (
    input  logic [11:0] k,
    input  logic [15:0] x,
    output logic [27:0] q,
    output logic [ 7:0] r
);
  logic [11:0] whole, part, parts;
  assign whole = k / 16;
  assign part  = k - whole * 16;
  assign parts = part != '0 ? whole + 1 : whole;
  assign q     = parts * x;

  // `x` modulo 251, with an estimate of the quotient.
  localparam int P = 251;
  localparam logic [8:0] M = 9'((1 << 16) / P);
  logic [24:0] full;
  logic [ 8:0] guess;
  logic [16:0] prod, rest;
  assign full  = x * M;
  assign guess = full >> 16;
  assign prod  = guess * P;
  assign rest  = {1'b0, x} - prod;
  assign r     = rest >= P ? 8'(rest - P) : rest[7:0];
endmodule
