// A format register that is a plain three-bit vector, read through a hold selection by an
// instance whose port has an enum type of five values. The select of a constant table by the
// port is x on the values 5 to 7, which the register never holds from reset: the facts of the
// enum port go to the registers that feed it.
package net_facts_port_pkg;
  typedef enum logic [2:0] {F0, F1, F2, F3, F4} fmt_e;
endpackage

module net_facts_port_leaf import net_facts_port_pkg::*; (
  input  fmt_e f_i,
  output logic y_o
);
  localparam logic [4:0] TAB = 5'b10110;
  assign y_o = TAB[f_i];
endmodule

module net_facts_port import net_facts_port_pkg::*; (
  input  logic clk_i,
  input  logic rst_ni,
  input  logic hold_i,
  input  logic ld_i,
  input  logic sel_i,
  output logic y_o
);
  logic [2:0] f_d, f_q, f;
  logic       y, y_q;
  assign f_d = sel_i ? 3'd4 : 3'd1;
  assign f   = hold_i ? f_q : f_d;
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) begin
      f_q <= 3'd0;
      y_q <= 1'b0;
    end else begin
      if (ld_i) f_q <= f_d;
      y_q <= y;
    end
  end
  net_facts_port_leaf u_leaf (.f_i(fmt_e'(f)), .y_o(y));
  assign y_o = y_q;
endmodule
