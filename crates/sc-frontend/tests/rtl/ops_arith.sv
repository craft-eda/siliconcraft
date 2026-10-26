// Arithmetic: add, subtract, multiply, divide, remainder, power, negation, signed and
// unsigned operands, mixed widths.
module ops_arith (
    input  logic [7:0]        a,
    input  logic [7:0]        b,
    input  logic signed [7:0] sa,
    input  logic signed [7:0] sb,
    output logic [7:0]        sum,
    output logic [7:0]        diff,
    output logic [7:0]        prod,
    output logic [7:0]        quo,
    output logic [7:0]        rem,
    output logic signed [8:0] ssum,
    output logic signed [7:0] sprod,
    output logic [7:0]        neg,
    output logic [7:0]        plus,
    output logic [15:0]       wide,
    output logic [7:0]        pw,
    output logic signed [8:0] sgn,
    output logic [7:0]        uns
);
  assign sum = a + b;
  assign diff = a - b;
  assign prod = a * b;
  assign quo = a / b;
  assign rem = a % b;
  assign ssum = sa + sb;
  assign sprod = sa * sb;
  assign neg = -a;
  assign plus = +a;
  assign wide = a * b + 16'd3;
  assign pw = a ** 2;
  assign sgn = $signed(a) + $signed(b);
  assign uns = $unsigned(sa);
endmodule
