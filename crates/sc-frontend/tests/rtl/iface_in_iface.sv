// An interface instance inside an interface is an error with its own code: the names of its
// signals would have to nest.
interface iface_in_iface_sub (
    input logic clk
);
  logic s;
  logic r;
  always_ff @(posedge clk) r <= s;
endinterface

interface iface_in_iface_if (
    input logic clk
);
  logic v;
  iface_in_iface_sub inner (.clk(clk));
  assign inner.s = v;
endinterface

module iface_in_iface (
    input logic clk,
    input logic x,
    output logic y
);
  iface_in_iface_if b (.clk(clk));
  assign b.v = x;
  assign y = b.inner.r;
endmodule
