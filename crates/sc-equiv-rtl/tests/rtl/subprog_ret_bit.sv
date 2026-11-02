// A two-state output assigned after a return under a condition that may be x.
module subprog_ret_bit (
    input  logic a,
    input  logic b,
    output bit   y
);
  task automatic t(input logic e, output bit o);
    o = 1'b0;
    if (e) return;
    o = 1'b1;
  endtask
  logic c;
  assign c = a ? b : 1'bx;
  always_comb t(c, y);
endmodule
