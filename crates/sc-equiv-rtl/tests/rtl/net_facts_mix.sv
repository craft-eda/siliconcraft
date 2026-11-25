// An enum port fed by a selection whose arms hold different registers: the then arm is
// {x_q[1], a ^ b} (a register bit and a gate), the else arm is y_q. The facts must take their
// bits from one arm each, never bit 1 of one arm with bit 0 of the other.
package net_facts_mix_pkg;
  typedef enum logic [1:0] {E0, E1, E2} e_t;
endpackage

module net_facts_mix_leaf import net_facts_mix_pkg::*; (
  input  e_t   e_i,
  output logic y_o
);
  assign y_o = e_i == E2;
endmodule

module net_facts_mix import net_facts_mix_pkg::*; (
  input  logic clk_i,
  input  logic rst_ni,
  input  logic s_i,
  input  logic a_i,
  input  logic b_i,
  input  logic [1:0] d_i,
  output logic y_o
);
  logic [1:0] x_q, y_q;
  logic       y;
  always_ff @(posedge clk_i or negedge rst_ni)
    if (!rst_ni) begin
      x_q <= 2'd0;
      y_q <= 2'd0;
    end else begin
      x_q <= d_i;
      y_q <= x_q;
    end
  net_facts_mix_leaf u_leaf (.e_i(e_t'(s_i ? {x_q[1], a_i ^ b_i} : y_q)), .y_o(y));
  assign y_o = y;
endmodule
