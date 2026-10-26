// Comparisons on unsigned and signed operands, wildcard equality and the conditional.
module ops_compare (
    input  logic [7:0]        a,
    input  logic [7:0]        b,
    input  logic signed [7:0] sa,
    input  logic signed [7:0] sb,
    output logic              eq,
    output logic              ne,
    output logic              lt,
    output logic              le,
    output logic              gt,
    output logic              ge,
    output logic              slt,
    output logic              sge,
    output logic              weq,
    output logic              wne,
    output logic [7:0]        pick
);
  assign eq = a == b;
  assign ne = a != b;
  assign lt = a < b;
  assign le = a <= b;
  assign gt = a > b;
  assign ge = a >= b;
  assign slt = sa < sb;
  assign sge = sa >= sb;
  assign weq = a ==? 8'b1010_??00;
  assign wne = a !=? 8'b01??_1111;
  assign pick = (a > b) ? a : b;
endmodule
