// Input ports that nothing is connected to: nets float, and a variable has the default value of its
// type (IEEE 1800-2023 23.3.3.2).
module undriven_var_port_leaf (
    input  bit       [1:0] b,
    input  var bit   [1:0] v,
    input  var logic [1:0] l,
    input  logic     [1:0] n,
    output logic     [1:0] yb,
    output logic     [1:0] yv,
    output logic     [1:0] yl,
    output logic     [1:0] yn
);
  assign yb = b;
  assign yv = v;
  assign yl = l;
  assign yn = n;
endmodule

module undriven_var_port (
    output logic [1:0] yb,
    output logic [1:0] yv,
    output logic [1:0] yl,
    output logic [1:0] yn
);
  undriven_var_port_leaf u (
      .b(),
      .v(),
      .l(),
      .n(),
      .yb,
      .yv,
      .yl,
      .yn
  );
endmodule
