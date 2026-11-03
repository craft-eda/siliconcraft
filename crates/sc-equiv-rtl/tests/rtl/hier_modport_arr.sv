// An array of interface instances, passed whole to an array interface port and by element to a
// scalar one (IEEE 1800-2023 25.3.3, 25.5).
interface hier_modport_arr_bus;
  logic [3:0] d;
  modport tgt (input d);
  modport ini (output d);
endinterface

module hier_modport_arr_mux (hier_modport_arr_bus.tgt in [0:1], input logic s, output logic [3:0] y);
  assign y = s ? in[1].d : in[0].d;
endmodule

module hier_modport_arr_drv (hier_modport_arr_bus.ini o, input logic [3:0] a);
  assign o.d = a;
endmodule

module hier_modport_arr (input logic [3:0] a, input logic [3:0] b, input logic s, output logic [3:0] y);
  hier_modport_arr_bus bus [0:1] ();
  hier_modport_arr_drv d0 (.o(bus[0]), .a(a));
  hier_modport_arr_drv d1 (.o(bus[1]), .a(b));
  hier_modport_arr_mux m (.in(bus), .s(s), .y(y));
endmodule
