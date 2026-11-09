// A conversion of a run-time value that may be x to a two-state type keeps the x (the don't care
// rule of the semantics page; IEEE 1800-2023 6.11.2 reads 0). `xs` is {s[1], x}.
typedef bit [1:0] b2_t;

module conv_x_leaf (input bit [1:0] p, output bit [1:0] q);
  assign q = p;
endmodule

module conv_x (
  input  bit [1:0] s,
  output bit [1:0] y_net, y_blk, y_cast, y_arg, y_ret, y_port,
  output bit y_inside
);
  logic [1:0] xs;
  assign xs = {s[1], 1'bx};

  assign y_net = xs;

  always_comb y_blk = xs;

  assign y_cast = b2_t'(xs);

  function automatic bit [1:0] ident(bit [1:0] v);
    return v;
  endfunction
  assign y_arg = ident(xs);

  function automatic bit [1:0] widen(logic [1:0] v);
    return v;
  endfunction
  assign y_ret = widen(xs);

  conv_x_leaf u (.p(xs), .q(y_port));

  // x only where the defined bit s[1] does not already decide the compare.
  assign y_inside = xs inside {2'b10};
endmodule
