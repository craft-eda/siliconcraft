// An array of interface instances and an array of interface ports. The signals of each
// element are ports `ch[0].v`, `ch[1].v` and so on, and the elements of the connection go to
// the elements of the port by position.
interface iface_array_ch;
  logic       v;
  logic [3:0] d;
  modport tx(output v, d);
  modport rx(input v, d);
endinterface

module iface_array_tx (
    input logic [1:0] sel,
    input logic [3:0] x,
    iface_array_ch.tx ch[2]
);
  for (genvar i = 0; i < 2; i++) begin : g
    assign ch[i].v = sel[i];
    localparam logic [3:0] K = 4'(i);
    assign ch[i].d = x + K;
  end
endmodule

module iface_array_rx (
    iface_array_ch.rx ch[2],
    output logic [3:0] sum
);
  assign sum = ch[0].d + ch[1].d + {3'b0, ch[0].v} + {3'b0, ch[1].v};
endmodule

module iface_array (
    input  logic [1:0] sel,
    input  logic [3:0] x,
    output logic [3:0] sum
);
  iface_array_ch bus[2] ();
  iface_array_tx t (
      .sel(sel),
      .x(x),
      .ch(bus)
  );
  iface_array_rx r (
      .ch(bus),
      .sum(sum)
  );
endmodule
