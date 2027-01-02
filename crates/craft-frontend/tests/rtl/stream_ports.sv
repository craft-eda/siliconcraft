// Streams at ports and arguments: a stream connected to an output port or passed as an output
// argument unpacks the value (11.4.14.3), a stream connected to an input port or passed as an
// input argument packs it (11.4.14); and a stream inside an expression, after a cast.
typedef logic [15:0] word_t;

module sub_out (
    output logic [7:0] o,
    input  logic [7:0] i
);
  assign o = i;
endmodule

module sub_in (
    output logic [15:0] o,
    input  logic [15:0] i
);
  assign o = i;
endmodule

module stream_ports (
    input  logic [15:0] a,
    input  logic [7:0]  b,
    output logic [7:0]  y_left,
    output logic [7:0]  y_right,
    output logic [3:0]  p,
    output logic [3:0]  q,
    output logic [7:0]  z,
    output logic [15:0] in_left,
    output logic [15:0] in_wide,
    output logic [15:0] in_fn,
    output logic [15:0] plus,
    output logic [15:0] shifted
);
  sub_out u_left (
      .o({<<4{y_left}}),
      .i(b)
  );
  sub_out u_right (
      .o({>>{y_right}}),
      .i(b)
  );
  sub_out u_two (
      .o({<<3{p, q}}),
      .i(b)
  );

  function automatic void f(output logic [7:0] r, input logic [7:0] v);
    r = v;
  endfunction
  always_comb f({<<2{z}}, b);

  function automatic logic [15:0] g(input logic [15:0] v);
    return v;
  endfunction

  sub_in u_in (
      .o(in_left),
      .i({<<4{a}})
  );
  sub_in u_wide (
      .o(in_wide),
      .i({<<4{b}})
  );
  assign in_fn   = g({<<8{a}});
  assign plus    = word_t'({<<8{a}}) + 16'd1;
  assign shifted = word_t'({<<{a}}) >> 3;
endmodule
