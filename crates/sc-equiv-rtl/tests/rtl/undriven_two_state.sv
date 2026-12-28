// A net bit that nothing drives, converted to a two-state type (IEEE 1800-2023 6.11.2): the z
// becomes a 0, so the variable has a value and is no copy of the net. The four-state copies are.
module undriven_two_state_leaf (
    input  logic [1:0] x,
    output bit   [1:0] y
);
  assign y = x;
endmodule

module undriven_two_state (
    input  logic       a,
    output bit   [1:0] y_var,
    output bit   [1:0] y_part,
    output bit   [1:0] y_port,
    output bit         y_two,
    output logic       y_four,
    output logic       y_copy
);
  wire [1:0] w;
  wire [1:0] p;
  bit [1:0] v;
  assign p[0] = a;
  always_comb v = w;
  assign y_var = v;
  assign y_part = p;
  undriven_two_state_leaf u (
      .x(),
      .y(y_port)
  );
  assign {y_two, y_four} = w;
  assign y_copy = w[1];
endmodule
