// Interface ports passed down a level, an interface with its own logic and a parameter read
// through a port, a modport chosen in the connection, and two instances of one interface with
// different widths, which are two modules.
interface iface_pass_if #(
    parameter int W = 4
) (
    input logic clk
);
  logic [W-1:0] d;
  logic [W-1:0] q;
  logic [W-1:0] r;
  // The interface registers its own copy of d.
  always_ff @(posedge clk) r <= d;
  assign q = r + 1'b1;
  modport drv(output d, input q);
  modport mon(input d, r, q);
endinterface

module iface_pass_leaf (
    iface_pass_if.drv p,
    input logic [7:0] x
);
  assign p.d = x[$bits(p.d)-1:0];
endmodule

// Passes its port to the leaf.
module iface_pass_mid (
    iface_pass_if.drv p,
    input logic [7:0] x
);
  iface_pass_leaf l (
      .p(p),
      .x(x)
  );
endmodule

module iface_pass_mon (
    iface_pass_if p,
    output logic [7:0] y
);
  // The width is a parameter of the instance, read through the port.
  localparam logic [7:0] W = 8'(p.W);
  assign y = 8'(p.r) + W;
endmodule

module iface_pass (
    input logic clk,
    input logic [7:0] x,
    output logic [7:0] y4,
    output logic [7:0] y6
);
  iface_pass_if #(.W(4)) a (.clk(clk));
  iface_pass_if #(.W(6)) b (.clk(clk));
  iface_pass_mid ma (
      .p(a),
      .x(x)
  );
  iface_pass_mid mb (
      .p(b),
      .x(x)
  );
  iface_pass_mon na (
      .p(a.mon),
      .y(y4)
  );
  iface_pass_mon nb (
      .p(b.mon),
      .y(y6)
  );
endmodule
