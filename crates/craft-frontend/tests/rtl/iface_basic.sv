// An interface instance and interface ports with modports. Each signal of a modport is a port
// of the module with the direction of the modport, and the instance in the top is part of the
// top: its signals are variables named after the instance.
interface iface_basic_bus #(
    parameter int W = 8
) (
    input logic clk
);
  logic         valid;
  logic         ready;
  logic [W-1:0] data;
  modport source(output valid, data, input ready);
  modport sink(input valid, data, output ready);
endinterface

module iface_basic_src (
    input logic clk,
    input logic [7:0] d,
    input logic v,
    iface_basic_bus.source bus
);
  always_ff @(posedge clk) begin
    bus.data  <= d;
    bus.valid <= v;
  end
endmodule

module iface_basic_snk (
    iface_basic_bus.sink bus,
    output logic [7:0] q,
    output logic got
);
  assign bus.ready = 1'b1;
  assign q = bus.data;
  assign got = bus.valid & bus.ready;
endmodule

module iface_basic (
    input logic clk,
    input logic [7:0] d,
    input logic v,
    output logic [7:0] q,
    output logic got
);
  iface_basic_bus #(.W(8)) b (.clk(clk));
  iface_basic_src s (
      .clk(clk),
      .d(d),
      .v(v),
      .bus(b)
  );
  iface_basic_snk k (
      .bus(b),
      .q(q),
      .got(got)
  );
endmodule
