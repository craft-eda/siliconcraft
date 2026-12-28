// Items that are wider than the selector (IEEE 1800-2023 12.5, 11.6.1): the selector is extended to
// their size, so items for each of its values cover it, and a `case` without a default is no latch.
module comb_case_wide_selector (
    input  logic        [2:0] s,
    input  logic signed [1:0] t,
    input  logic        [7:0] d,
    output logic        [3:0] y,
    output logic        [3:0] z,
    output logic        [3:0] w
);
  always @(*) begin
    case (s)
      0, 1, 2: y = d[3:0];
      3: y = d[7:4];
      4, 5: y = d[5:2];
      6, 7: y = 4'h9;
    endcase
  end
  // A signed selector is extended by its sign when all items are signed.
  always_comb
    case (t)
      -2: z = d[3:0];
      -1: z = d[7:4];
      0: z = 4'h1;
      1: z = 4'h2;
    endcase
  // A bit that is a constant and a bit that is read twice.
  always_comb
    case ({t[0], 1'b1, t[0]})
      3'b010: w = d[3:0];
      3'b111: w = d[7:4];
    endcase
endmodule
