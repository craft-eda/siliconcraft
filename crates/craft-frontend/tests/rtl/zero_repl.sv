// A replication with the count 0 is ignored inside a concatenation (IEEE Std 1800-2023
// 11.4.12.1). With W equal to N nothing is padded.
module zero_repl #(
    parameter int W = 4,
    parameter int N = 4
) (
    input  logic [N-1:0] a,
    output logic [W-1:0] y
);
  assign y = {{(W - N) {1'b0}}, a};
endmodule
