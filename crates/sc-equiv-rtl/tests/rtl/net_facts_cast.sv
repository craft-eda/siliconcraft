// `net_facts` with the state loaded from an input through a cast: the state can be 3, so the
// enum fact is false and the search must drop it (IEEE 1800-2023 6.19.4).
module net_facts_cast (
  input  logic       clk_i,
  input  logic       rst_ni,
  input  logic [1:0] d_i,
  output logic       y_o
);
  typedef enum logic [1:0] {S0, S1, S2} st_e;
  st_e  s_q;
  logic y_q;
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) begin
      s_q <= S0;
      y_q <= 1'b0;
    end else begin
      s_q <= st_e'(d_i);
      y_q <= ^s_q;
    end
  end
  assign y_o = y_q;
endmodule
