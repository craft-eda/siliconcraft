// The gold of the netlist run test of a register that is a higher element of a packed array
// while another element is not written by the reset: element 2 resets, elements 1 and 0 hold.
// Gold names the bits of the registers by element (`q[2][3]`), synthesis names its flops by
// vector bit (`q_reg[11]`): the bit `q[2][3]` is the flop `q_reg[11]`, not `q_reg[3]`.
module net_pipe_hi (input logic clk_i, input logic rst_ni,
                    input logic [11:0] d_i, output logic [11:0] q_o);
  logic [2:0][3:0] q;
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) q[2] <= '0;
    else q <= d_i;
  end
  assign q_o = q;
endmodule
