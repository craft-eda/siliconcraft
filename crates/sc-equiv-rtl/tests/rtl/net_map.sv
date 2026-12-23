// The gold of the netlist run tests with seeded errors: registers with both reset values, one
// that only holds its reset value, one without a reset that reads it, and a read outside a value.
module net_map (input logic clk_i, input logic rst_ni, input logic d_i, input logic e_i,
                input logic [1:0] i_i, input logic [2:0] v_i,
                output logic a_o, output logic b_o, output logic u_o, output logic s_o);
  logic a_q, b_q, c_q, u_q;
  always_ff @(posedge clk_i or negedge rst_ni)
    if (!rst_ni) begin
      a_q <= 1'b1;
      b_q <= 1'b0;
    end else begin
      a_q <= d_i;
      b_q <= e_i;
    end
  always_ff @(posedge clk_i)
    if (!rst_ni) c_q <= 1'b0;
    else c_q <= c_q;
  always_ff @(posedge clk_i) u_q <= c_q ? d_i : e_i;
  assign a_o = a_q;
  assign b_o = b_q;
  assign u_o = u_q;
  assign s_o = v_i[i_i];
endmodule
