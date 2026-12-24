// Reset tests that compare with a literal wider than the reset (IEEE 1800-2023 11.6.1 widens the
// reset, which keeps its value), in named blocks.
module ff_async_cmp (
  input  logic       clk,
  input  logic       rst_n,
  input  logic       rst,
  input  logic [3:0] d,
  output logic [3:0] a_o,
  output logic [3:0] b_o,
  output logic [3:0] c_o,
  output logic [3:0] e_o,
  output logic [3:0] f_o
);
  always_ff @(posedge clk or negedge rst_n)
  begin : named
    if (rst_n==0) begin
      a_o <= 4'h3;
    end
    else if (d[0] == 1'b1) begin
      a_o <= 4'h9;
    end
    else begin
      a_o <= d;
    end
  end

  always_ff @(posedge clk or negedge rst_n)
    if (0 === rst_n) b_o <= 4'h4;
    else b_o <= d;

  always_ff @(posedge clk or negedge rst_n)
    if (rst_n != 1) c_o <= 4'h5;
    else c_o <= d;

  always_ff @(posedge clk or posedge rst)
    if (rst == 1) e_o <= 4'h6;
    else e_o <= d;

  always_ff @(posedge clk or posedge rst)
    if (!(rst == 2'd0)) f_o <= 4'h7;
    else f_o <= d;
endmodule
