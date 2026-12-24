// Arrays of module instances connected to arrays of interface instances (IEEE 1800-2023
// 23.3.3.5): each instance takes one element by position from the left; an array inside a
// generate loop; the port of the interface split over its elements.
interface iface_arr_inst_bus (
    input logic en
);
  logic [3:0] d;
  modport src(output d, input en);
  modport snk(input d, input en);
endinterface

module iface_arr_inst_drv (
    iface_arr_inst_bus.src o,
    input logic [3:0] a
);
  assign o.d = o.en ? a : 4'd0;
endmodule

module iface_arr_inst_get (
    iface_arr_inst_bus.snk i,
    output logic [3:0] y
);
  assign y = i.en ? i.d : ~i.d;
endmodule

module iface_arr_inst_row (
    iface_arr_inst_bus.snk r[1:0],
    output logic [7:0] y
);
  assign y = {r[1].d, r[0].d};
endmodule

module iface_arr_inst (
    input logic [11:0] a,
    input logic [2:0] en,
    input logic [15:0] b,
    output logic [11:0] y_same,
    output logic [11:0] y_rev,
    output logic [15:0] y_gen
);
  iface_arr_inst_bus x[0:2] (.en(en));
  iface_arr_inst_drv d[0:2] (.o(x), .a(a));
  iface_arr_inst_get g[0:2] (.i(x), .y(y_same));
  iface_arr_inst_get h[2:0] (.i(x), .y(y_rev));

  for (genvar i = 0; i < 2; i++) begin : gl
    iface_arr_inst_bus l[1:0] (.en(en[i]));
    iface_arr_inst_drv u0 (.o(l[0]), .a(b[8*i+:4]));
    iface_arr_inst_drv u1 (.o(l[1]), .a(b[8*i+4+:4]));
    iface_arr_inst_row r (.r(l), .y(y_gen[8*i+:8]));
  end
endmodule
