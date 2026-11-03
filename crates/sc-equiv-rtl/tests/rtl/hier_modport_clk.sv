// An interface with a clock port whose connection is a port of the module, a package import in
// its header, parameters and a derived range, used through modports (IEEE 1800-2023 25.3, 25.5).
package hier_modport_clk_pkg;
  function automatic integer iomsb(input integer n);
    return n > 0 ? n - 1 : 0;
  endfunction
endpackage

interface hier_modport_clk_bus
  import hier_modport_clk_pkg::*;
(
  input logic clk
);
  parameter int unsigned DATA_WIDTH = 4;
  parameter int unsigned STRB_WIDTH = DATA_WIDTH / 2;

  logic                                         valid;
  logic [DATA_WIDTH-1:0]                        data;
  logic [hier_modport_clk_pkg::iomsb(STRB_WIDTH):0] strb;

  modport source (output valid, data, strb);
  modport sink (input valid, data, strb);
endinterface

module hier_modport_clk_src (hier_modport_clk_bus.source o, input logic [3:0] a);
  assign o.valid = |a;
  assign o.data = a;
  assign o.strb = a[1:0];
endmodule

module hier_modport_clk_dst (input logic clk, hier_modport_clk_bus.sink i, output logic [3:0] y);
  always_ff @(posedge clk) y <= i.valid ? i.data : '0;
endmodule

module hier_modport_clk (input logic clk, input logic [3:0] a, output logic [3:0] y, output logic [3:0] z);
  hier_modport_clk_bus s1 (.clk(clk));
  hier_modport_clk_bus s2 (.clk(clk));
  hier_modport_clk_src p1 (.o(s1), .a(a));
  hier_modport_clk_src p2 (.o(s2), .a(~a));
  hier_modport_clk_dst c1 (.clk(clk), .i(s1), .y(y));
  hier_modport_clk_dst c2 (.clk(clk), .i(s2), .y(z));
endmodule
