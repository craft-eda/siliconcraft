// A clock that is a member of a packed struct beside data: `tag_i.clk` is bit 2 of the port. A register
// on another clock samples what it clocks.
package net_clk_tag_pkg;
  typedef struct packed {
    logic clk;
    logic op;
    logic par;
  } tag_t;
endpackage

module net_clk_tag_client
  import net_clk_tag_pkg::*;
(
    input  tag_t tag_i,
    output logic out_o
);
  logic op_q;
  always_ff @(posedge tag_i.clk) begin
    op_q <= tag_i.op;
    if (op_q) out_o <= tag_i.par;
  end
endmodule

module net_clk_tag
  import net_clk_tag_pkg::*;
(
    input  logic clk_i,
    input  tag_t tag_i,
    output logic q_o
);
  logic sent;
  net_clk_tag_client u_client (
      .tag_i,
      .out_o(sent)
  );
  always_ff @(posedge clk_i) q_o <= sent;
endmodule
