// Array query functions ($size) on an array of interface instances evaluate as constants.
interface iface_array_size_if;
  logic [7:0] d;
  modport src(output d);
  modport snk(input d);
endinterface

module iface_array_size_mux #(
    parameter int N = 1
) (
    iface_array_size_if.snk s[N],
    output logic [7:0] y
);
  assign y = s[0].d ^ s[N-1].d;
endmodule

module iface_array_size (
    input  logic [7:0] a,
    input  logic [7:0] b,
    output logic [7:0] y
);
  iface_array_size_if bus[2] ();
  assign bus[0].d = a;
  assign bus[1].d = b;

  iface_array_size_mux #(
      .N($size(bus))
  ) u_mux (
      .s(bus),
      .y(y)
  );
endmodule
