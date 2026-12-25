// An asynchronous FIFO of two entries: each side has a binary and a gray pointer, and the gray one
// goes through two flops of the other clock.
module net_clk_fifo (
  input  logic       w_clk, input logic w_rst_n, input logic w_valid_i, output logic w_ready_o,
  input  logic [1:0] w_data_i,
  input  logic       r_clk, input logic r_rst_n, input logic r_ready_i, output logic r_valid_o,
  output logic [1:0] r_data_o
);
  logic [1:0] wbin_q, wgray_q, rs1_q, rs2_q, wbin_d;
  logic [1:0] rbin_q, rgray_q, ws1_q, ws2_q, rbin_d;
  logic [1:0] mem_q [2];
  logic push, pop;

  assign w_ready_o = wgray_q != ~rs2_q;
  assign push = w_valid_i & w_ready_o;
  assign wbin_d = wbin_q + {1'b0, push};
  always_ff @(posedge w_clk or negedge w_rst_n)
    if (!w_rst_n) begin
      wbin_q  <= '0;
      wgray_q <= '0;
      rs1_q   <= '0;
      rs2_q   <= '0;
    end else begin
      wbin_q  <= wbin_d;
      wgray_q <= wbin_d ^ (wbin_d >> 1);
      rs1_q   <= rgray_q;
      rs2_q   <= rs1_q;
    end
  always_ff @(posedge w_clk)
    if (push) mem_q[wbin_q[0]] <= w_data_i;

  assign r_valid_o = rgray_q != ws2_q;
  assign pop = r_ready_i & r_valid_o;
  assign rbin_d = rbin_q + {1'b0, pop};
  assign r_data_o = mem_q[rbin_q[0]];
  always_ff @(posedge r_clk or negedge r_rst_n)
    if (!r_rst_n) begin
      rbin_q  <= '0;
      rgray_q <= '0;
      ws1_q   <= '0;
      ws2_q   <= '0;
    end else begin
      rbin_q  <= rbin_d;
      rgray_q <= rbin_d ^ (rbin_d >> 1);
      ws1_q   <= wgray_q;
      ws2_q   <= ws1_q;
    end
endmodule
