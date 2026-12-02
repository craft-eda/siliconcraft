// A maybe-x value converted to a two-state type: the low bit is x when e is 1, a don't care, the defined bit s[1]
// is compared.
typedef bit [1:0] b2_t;

module dc_conv (
  input  bit e,
  input  bit [1:0] s,
  output bit [1:0] y_net, y_blk, y_cast, y_arg,
  output bit y_inside
);
  logic [1:0] xs;
  assign xs = {s[1], e ? 1'bx : s[0]};

  assign y_net = xs;
  always_comb y_blk = xs;
  assign y_cast = b2_t'(xs);

  function automatic bit [1:0] ident(bit [1:0] v);
    return v;
  endfunction
  assign y_arg = ident(xs);

  // x only where the defined bit s[1] does not already decide the compare.
  assign y_inside = xs inside {2'b10};
endmodule
