// Two clock domains with a reset of their own: a toggle that crosses, and a pulse for each of its edges.
module net_clk_domains (
  input  logic clk_a, input logic rst_an, input logic go_i,
  input  logic clk_b, input logic rst_bn, output logic pulse_o, output logic busy_o
);
  logic tog_q, busy_q;
  always_ff @(posedge clk_a or negedge rst_an)
    if (!rst_an) begin
      tog_q  <= 1'b0;
      busy_q <= 1'b0;
    end else begin
      tog_q  <= tog_q ^ go_i;
      busy_q <= go_i;
    end
  logic [2:0] s_q;
  always_ff @(posedge clk_b or negedge rst_bn)
    if (!rst_bn) s_q <= 3'b000;
    else s_q <= {s_q[1:0], tog_q};
  assign pulse_o = s_q[2] ^ s_q[1];
  assign busy_o = busy_q;
endmodule
