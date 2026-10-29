// A static variable of a procedure in an interface is named after the interface instance, so
// two instances have two variables.
interface iface_static_if (
    input logic clk
);
  logic v, w;
  always_ff @(posedge clk) begin : blk
    logic t;
    t = v;
    w <= t;
  end
endinterface

module iface_static (
    input logic clk,
    input logic x,
    output logic y
);
  iface_static_if a (clk);
  iface_static_if b (clk);
  assign a.v = x;
  assign b.v = a.w;
  assign y = b.w;
endmodule
