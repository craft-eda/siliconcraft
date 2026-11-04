// A conditional operator whose condition may be x and whose result type is two-state (both arms
// are two-state): the arms merge as for any x condition, and the value is a two-state value,
// where an x bit reads 0 (IEEE 1800-2023 11.4.11 for the merge, 6.11.2 for the conversion).
// Bits the arms agree on keep their value. The conversion is made where the operator is mapped,
// so every store of the value (continuous assignment, blocking assignment, return, argument)
// reads 0 for the x.
module two_state_cond_x (
  input  bit [1:0] s,
  input  bit [3:0] a, b,
  input  logic     t,
  input  logic [3:0] la, lb, lc,
  output bit [3:0] y_net, y_blk, y_ret, y_arg, y_def, y_log, y_nest
);
  logic [1:0] xs;
  assign xs = {s[1], 1'bx};

  assign y_net = xs[0] ? a : b;

  always_comb y_blk = xs[0] ? a : b;

  function automatic bit [3:0] pick(logic c, bit [3:0] p, bit [3:0] q);
    return c ? p : q;
  endfunction
  assign y_ret = pick(xs[0], a, b);

  function automatic bit [3:0] ident(bit [3:0] v);
    return v;
  endfunction
  assign y_arg = ident(xs[0] ? a : b);

  // A condition that is defined reads the arm.
  assign y_def = t ? a : b;

  // Four-state arms that are defined, stored in a two-state output: the merge is the only x.
  assign y_log = xs[0] ? la : lb;
  assign y_nest = xs[0] ? (xs[0] ? la : lb) : lc;
endmodule
