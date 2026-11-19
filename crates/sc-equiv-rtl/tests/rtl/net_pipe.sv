// The gold of the netlist run test of a pipeline register shaped like the FPnew stages: a packed
// array with an ascending outer range whose element 0 is combinational and element 1 is the
// register, once of a logic vector and once of an enum type. Gold names the bits of the
// register by element (`res_q[1][1]`), synthesis names its flops by vector bit (`res_q_reg[1]`).
module net_pipe (input logic clk_i, input logic rst_ni, input logic ld_i,
                 input logic [1:0] d_i, input logic [1:0] e_i,
                 output logic [1:0] q_o, output logic [1:0] r_o);
  typedef enum logic [1:0] {A = 2'd0, B = 2'd1, C = 2'd2} op_e;
  logic [0:1][1:0] res_q;
  op_e [0:1] op_q;
  assign res_q[0] = d_i;
  assign op_q[0] = op_e'(e_i);
  always_ff @(posedge clk_i) begin
    if (ld_i) begin
      res_q[1] <= res_q[0];
      op_q[1] <= op_q[0];
    end
  end
  assign q_o = res_q[1];
  assign r_o = op_q[1];
endmodule
