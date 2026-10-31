// Other spellings of the reset test: a comparison with a constant, the negative clock edge, a
// comma in the event list, and a reset test through `~`.
module ff_async_forms (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       rst,
    input  logic [3:0] d,
    output logic [3:0] n_o,
    output logic [3:0] c_o,
    output logic [3:0] t_o
);
  always_ff @(negedge clk or negedge rst_n) begin
    if (rst_n == 1'b0) n_o <= 4'h3;
    else n_o <= d;
  end

  always_ff @(posedge clk, posedge rst) begin
    if (rst == 1'b1) c_o <= 4'h4;
    else c_o <= d;
  end

  always_ff @(posedge clk or negedge rst_n) begin
    if (~rst_n) t_o <= 4'h2;
    else t_o <= d;
  end
endmodule
