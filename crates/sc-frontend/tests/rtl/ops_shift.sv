// Logical and arithmetic shifts, constant and variable amounts.
module ops_shift (
    input  logic [7:0]        a,
    input  logic signed [7:0] sa,
    input  logic [2:0]        n,
    output logic [7:0]        shl_c,
    output logic [7:0]        shr_c,
    output logic [7:0]        shl_v,
    output logic [7:0]        shr_v,
    output logic signed [7:0] ashl_c,
    output logic signed [7:0] ashr_c,
    output logic signed [7:0] ashr_v
);
  assign shl_c = a << 2;
  assign shr_c = a >> 3;
  assign shl_v = a << n;
  assign shr_v = a >> n;
  assign ashl_c = sa <<< 1;
  assign ashr_c = sa >>> 2;
  assign ashr_v = sa >>> n;
endmodule
