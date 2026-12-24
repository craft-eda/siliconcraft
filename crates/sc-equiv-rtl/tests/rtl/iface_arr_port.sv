// Arrays of interface instances connected to array ports (IEEE 1800-2023 23.3.3.5): the elements
// match by position from the left, whatever the indices and the direction of the two ranges; a
// whole array, a slice, an indexed slice, an array port passed on whole, by slice and by element.
interface iface_arr_port_bus;
  logic [3:0] d;
  modport src(output d);
  modport snk(input d);
endinterface

module iface_arr_port_drv (
    iface_arr_port_bus.src o[4],
    input logic [15:0] a
);
  for (genvar i = 0; i < 4; i++) begin : g
    assign o[i].d = a[4*i+:4];
  end
endmodule

// Reads the elements by their index: element 1 is the leftmost one of `up` and the rightmost
// one of `dn`.
module iface_arr_port_two (
    iface_arr_port_bus.snk up[1:2],
    iface_arr_port_bus.snk dn[2:1],
    output logic [15:0] y
);
  assign y = {up[1].d, up[2].d, dn[1].d, dn[2].d};
endmodule

module iface_arr_port_one (
    iface_arr_port_bus.snk i,
    output logic [3:0] y
);
  assign y = i.d;
endmodule

module iface_arr_port_mid (
    iface_arr_port_bus.snk p[3:0],
    output logic [15:0] y_whole,
    output logic [15:0] y_slice,
    output logic [3:0] y_one,
    output logic [15:0] y_own
);
  iface_arr_port_sum s (.i(p), .y(y_whole));
  iface_arr_port_two t (.up(p[2:1]), .dn(p[1:0]), .y(y_slice));
  iface_arr_port_one o (.i(p[2]), .y(y_one));
  assign y_own = {p[3].d, p[2].d, p[1].d, p[0].d};
endmodule

module iface_arr_port_sum (
    iface_arr_port_bus.snk i[0:3],
    output logic [15:0] y
);
  assign y = {i[0].d, i[1].d, i[2].d, i[3].d};
endmodule

module iface_arr_port (
    input logic [15:0] a,
    input logic [15:0] b,
    output logic [15:0] y_up_whole,
    output logic [15:0] y_up_slice,
    output logic [3:0] y_up_one,
    output logic [15:0] y_up_own,
    output logic [15:0] y_dn_whole,
    output logic [15:0] y_dn_slice,
    output logic [3:0] y_dn_one,
    output logic [15:0] y_dn_own,
    output logic [15:0] y_two,
    output logic [15:0] y_idx
);
  iface_arr_port_bus up[0:3] ();
  iface_arr_port_bus dn[4:1] ();
  iface_arr_port_drv du (.o(up), .a(a));
  iface_arr_port_drv dd (.o(dn), .a(b));
  iface_arr_port_mid mu (
      .p(up),
      .y_whole(y_up_whole),
      .y_slice(y_up_slice),
      .y_one(y_up_one),
      .y_own(y_up_own)
  );
  iface_arr_port_mid md (
      .p(dn),
      .y_whole(y_dn_whole),
      .y_slice(y_dn_slice),
      .y_one(y_dn_one),
      .y_own(y_dn_own)
  );
  iface_arr_port_two tw (.up(up[1:2]), .dn(dn[4:3]), .y(y_two));
  iface_arr_port_two ti (.up(dn[3-:2]), .dn(up[0+:2]), .y(y_idx));
endmodule
