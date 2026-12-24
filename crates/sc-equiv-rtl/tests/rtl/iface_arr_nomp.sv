// An array of interface ports without a modport is refused.
interface iface_arr_nomp_bus;
  logic d;
endinterface

module iface_arr_nomp_get (
    iface_arr_nomp_bus p[0:1],
    output logic y
);
  assign y = p[0].d ^ p[1].d;
endmodule

module iface_arr_nomp (
    input logic [1:0] a,
    output logic y
);
  iface_arr_nomp_bus b[0:1] ();
  assign b[0].d = a[0];
  assign b[1].d = a[1];
  iface_arr_nomp_get g (.p(b), .y(y));
endmodule
