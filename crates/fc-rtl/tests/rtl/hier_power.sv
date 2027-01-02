// The power operator (IEEE 1800-2023 11.4.3) in constant expressions: a declared range and the
// index of a select in a loop generate block, where slang evaluated the value. `y` is `a` with
// its bits reversed.
module hier_power #(
  parameter int N = 2
) (
  input  logic [2**N-1:0] a,
  output logic [2**N-1:0] y
);
  for (genvar l = 0; l < 2 ** N; l++) begin : g
    assign y[2 ** N - 1 - l] = a[l];
  end
endmodule
