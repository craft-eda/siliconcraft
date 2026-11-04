// A loop whose header declares its control variable, nested under a branch whose condition is
// not a constant (the shape of the pseudo-LRU update of cva6_tlb). The variable is known by its
// own init, condition and step (IEEE 1800-2023 12.7.1), whatever the depth of the branch.
module loop_in_branch #(
  parameter int unsigned N = 4
) (
  input  logic [N-1:0] hit,
  input  logic         acc,
  input  logic [2:0]   q,
  output logic [2:0]   t
);
  always_comb begin
    t = q;
    for (int unsigned i = 0; i < N; i++) begin
      automatic int unsigned base, sh, ni;
      if (hit[i] & acc) begin
        for (int unsigned lvl = 0; lvl < $clog2(N); lvl++) begin
          base = $unsigned((2 ** lvl) - 1);
          sh = $clog2(N) - lvl;
          ni = ~((i >> (sh - 1)) & 32'b1);
          t[base+(i>>sh)] = ni[0];
        end
      end
    end
  end
endmodule
