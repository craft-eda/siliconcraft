// Gated clocks joined in an array with two levels and in a vector with data beside them, and used bit by
// bit: by constant indices of a loop and of a parameter, and through inverters in pairs (IEEE 1800-2023
// 11.4.12, 11.5.1, 11.4.8). `~` of a clock rises when the clock falls (9.4.2, Table 9-2).
module ff_clock_vector_gate (
    input  logic clk_i,
    input  logic en_i,
    output logic clk_o
);
  logic en_latch;
  always_latch if (!clk_i) en_latch = en_i;
  assign clk_o = clk_i & en_latch;
endmodule

module ff_clock_vector #(
    parameter int unsigned Pick = 2
) (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] en,
    input  logic [7:0] d,
    output logic [3:0] q,
    output logic [4:0] p,
    output logic [1:0] back
);
  logic [1:0][1:0] gclk;
  logic [5:0] both;
  logic [2:0] low;
  logic [2:0] high;
  for (genvar i = 0; i < 2; i++) begin : gen_row
    for (genvar k = 0; k < 2; k++) begin : gen_col
      ff_clock_vector_gate u_gate (
          .clk_i(clk),
          .en_i (en[2*i+k]),
          .clk_o(gclk[i][k])
      );
      always_ff @(posedge gclk[i][k] or negedge rst_n)
        if (!rst_n) q[2*i+k] <= 1'b0;
        else q[2*i+k] <= d[2*i+k];
    end
  end
  assign both = {d[7:6], gclk};
  assign back = both[5:4];
  always_ff @(posedge both[Pick] or negedge rst_n)
    if (!rst_n) p[0] <= 1'b0;
    else p[0] <= d[4];
  assign low  = ~{gclk[1], clk};
  assign high = ~low;
  always_ff @(negedge low[0] or negedge rst_n)
    if (!rst_n) p[1] <= 1'b0;
    else p[1] <= d[5];
  always_ff @(negedge low[2] or negedge rst_n)
    if (!rst_n) p[2] <= 1'b0;
    else p[2] <= d[0];
  always_ff @(posedge high[1] or negedge rst_n)
    if (!rst_n) p[3] <= 1'b0;
    else p[3] <= d[1];
  logic not_clk, gated;
  assign not_clk = !clk;
  ff_clock_vector_gate u_last (
      .clk_i(!not_clk),
      .en_i (en[0] ^ en[1]),
      .clk_o(gated)
  );
  always_ff @(posedge gated or negedge rst_n)
    if (!rst_n) p[4] <= 1'b0;
    else p[4] <= d[2];
endmodule
