// The gold of the netlist run test of a register of a packed struct type, reduced from the CSR
// `dcsr_q` of cv32e40p: a register without a reset that loads `d_i` while `ld_i`. Gold names
// its bits by member (`s_q[2:0].cause[1]`), synthesis names its flops by vector bit
// (`s_q_reg[1]`).
module net_struct (input logic clk_i, input logic rst_ni, input logic ld_i,
                   input logic [2:0] d_i, output logic [2:0] q_o);
  typedef struct packed {
    logic [2:1] cause;
    logic       step;
  } s_t;
  s_t s_q;
  always_ff @(posedge clk_i) begin
    if (ld_i) s_q <= d_i;
  end
  assign q_o = s_q;
endmodule
