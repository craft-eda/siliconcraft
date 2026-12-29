// The reset value is a variable or net that a constant drives, also through another one and in a
// generate block: the value is the same at every edge (IEEE 1800-2023 10.3.2).
module ff_rst_driven #(
    parameter bit High = 1'b0
) (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] d,
    output logic [3:0] q,
    output logic [3:0] p
);
  logic [3:0] start, again;
  wire  [3:0] fixed = 4'h6;
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) q <= start;
    else q <= d;
  end
  if (High) begin : gen_high
    assign start = {4{1'b0}};
  end else begin : gen_low
    assign start = {4{1'b1}};
  end
  assign again = ~fixed ^ start;
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) p <= again;
    else p <= q;
  end
endmodule
