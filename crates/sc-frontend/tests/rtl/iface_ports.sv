// A port of the interface that a modport lists (`clk`), and an output port of the interface:
// the instance connects them like the ports of a module.
interface iface_ports_if (
    input logic clk,
    output logic o
);
  logic q;
  always_ff @(posedge clk) q <= ~q;
  assign o = q;
  modport m(input clk, input q);
endinterface

module iface_ports_leaf (
    iface_ports_if.m p,
    input logic d,
    output logic y
);
  logic r;
  always_ff @(posedge p.clk) r <= d & p.q;
  assign y = r;
endmodule

module iface_ports (
    input logic clk,
    input logic d,
    output logic o,
    output logic y
);
  iface_ports_if i (
      .clk(clk),
      .o(o)
  );
  iface_ports_leaf l (
      .p(i),
      .d(d),
      .y(y)
  );
endmodule
