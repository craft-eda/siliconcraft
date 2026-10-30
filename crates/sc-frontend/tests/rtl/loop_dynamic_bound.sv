// A loop whose condition is not a constant but has a static bound is unrolled to that bound
// with the condition as a guard; the iterations past the dynamic end change nothing.
module loop_dynamic_bound #(
    parameter int W = 8
) (
    input  logic [W-1:0]         a,
    input  logic [$clog2(W):0]   n,
    output logic [W-1:0]         strobe,
    output logic [W-1:0]         clk_en,
    output logic [$clog2(W):0]   lead
);
  // The bound is an input narrower than the compare: the loop runs at most 2**($clog2(W)+1)-1
  // times (the shape of the strobe and clock enable loops of a streaming engine).
  always_comb begin
    strobe = '0;
    for (int i = 0; i <= n; i++) begin
      strobe[i*1+:1] = 1'b1;
    end
  end

  always_comb begin
    clk_en = '0;
    for (int i = 0; i < n; i++) begin
      clk_en[i] = 1'b1;
    end
  end

  // A constant conjunct and a data dependent one (the shape of a leading sign detector): the
  // loop stops at the first difference, and `i` is read after the loop.
  always_comb begin
    automatic logic done = 1'b0;
    lead = W - 1;
    for (int i = W - 2; i >= 0 && done == 0; i = i - 1) begin
      if (a[i+1] != a[i]) begin
        lead = W - i - 2;
        done = 1'b1;
      end
    end
  end
endmodule
