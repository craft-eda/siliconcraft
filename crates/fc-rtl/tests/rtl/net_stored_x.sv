// The gold of the netlist run tests of a stored x: `q_q` takes an x when `x_i` is 1, `p_q` copies
// it a clock later. A netlist may resolve the two stored bits apart from each other.
module net_stored_x (input logic clk_i, input logic rst_ni, input logic x_i, input logic d_i,
                     output logic p_o);
  logic q_q, p_q;
  always_ff @(posedge clk_i or negedge rst_ni)
    if (!rst_ni) q_q <= 1'b0;
    else q_q <= x_i ? 1'bx : d_i;
  always_ff @(posedge clk_i or negedge rst_ni)
    if (!rst_ni) p_q <= 1'b0;
    else p_q <= q_q;
  assign p_o = p_q;
endmodule
