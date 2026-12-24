// Elements of arrays of interface instances (IEEE 1800-2023 23.3.3.5, 25.3) by a constant and by
// a genvar, of ascending and descending ranges that do not start at 0; and the members of an
// element read and driven by name.
interface iface_arr_sel_bus;
  logic [3:0] d;
  logic v;
  modport src(output d, output v);
  modport snk(input d, input v);
endinterface

module iface_arr_sel_drv #(
    parameter logic [3:0] K = 4'd0
) (
    iface_arr_sel_bus.src o,
    input logic [3:0] a
);
  assign o.d = a ^ K;
  assign o.v = ^a;
endmodule

module iface_arr_sel_get (
    iface_arr_sel_bus.snk i,
    output logic [4:0] y
);
  assign y = {i.v, i.d};
endmodule

module iface_arr_sel (
    input logic [3:0] a,
    input logic [3:0] b,
    output logic [4:0] y_up2,
    output logic [4:0] y_up3,
    output logic [4:0] y_up4,
    output logic [4:0] y_dn5,
    output logic [4:0] y_dn6,
    output logic [4:0] y_dn7,
    output logic [3:0] y_name,
    output logic [11:0] y_gen
);
  iface_arr_sel_bus up[2:4] ();
  iface_arr_sel_bus dn[7:5] ();
  iface_arr_sel_drv #(4'd1) u2 (.o(up[2]), .a(a));
  iface_arr_sel_drv #(4'd2) u3 (.o(up[3]), .a(b));
  iface_arr_sel_drv #(4'd3) u4 (.o(up[4]), .a(a));
  for (genvar i = 5; i < 8; i++) begin : g
    if (i == 6) begin : mid
      assign dn[i].d = a + b;
      assign dn[i].v = up[i-3].v;
    end else begin : side
      iface_arr_sel_drv #(4'(i)) u (.o(dn[i]), .a(up[i-3].d));
    end
    assign y_gen[4*(i-5)+:4] = dn[i].d;
  end
  iface_arr_sel_get g2 (.i(up[2]), .y(y_up2));
  iface_arr_sel_get g3 (.i(up[3]), .y(y_up3));
  iface_arr_sel_get g4 (.i(up[4].snk), .y(y_up4));
  iface_arr_sel_get h5 (.i(dn[5]), .y(y_dn5));
  iface_arr_sel_get h6 (.i(dn[6]), .y(y_dn6));
  iface_arr_sel_get h7 (.i(dn[7]), .y(y_dn7));
  assign y_name = up[4].d & ~dn[7].d;
endmodule
