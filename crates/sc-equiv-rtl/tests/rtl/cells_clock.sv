// Clock cells that the RTL instantiates: a gate that the RTL declares as a module without a body
// (named by `black_boxes`), and two inverters and a multiplexer that no source defines.
module sky130_fd_sc_hd__sdlclkp_1 (input CLK, input GATE, input SCE, output GCLK);
endmodule

module cells_clock (
  input logic clk_i,
  input logic rst_ni,
  input logic en_i,
  input logic test_i,
  input logic d_i,
  output logic q_o
);
  logic gclk, gclk_n, gclk_b, clk;
  sky130_fd_sc_hd__sdlclkp_1 u_icg (.CLK(clk_i), .GATE(en_i), .SCE(test_i), .GCLK(gclk));
  sky130_fd_sc_hd__clkinv_1 u_inv0 (.A(gclk), .Y(gclk_n));
  sky130_fd_sc_hd__clkinv_1 u_inv1 (.A(gclk_n), .Y(gclk_b));
  sky130_fd_sc_hd__mux2_1 u_mux (.A0(gclk_b), .A1(clk_i), .S(test_i), .X(clk));
  always_ff @(posedge clk or negedge rst_ni) begin
    if (!rst_ni) q_o <= 1'b0;
    else q_o <= d_i;
  end
endmodule
