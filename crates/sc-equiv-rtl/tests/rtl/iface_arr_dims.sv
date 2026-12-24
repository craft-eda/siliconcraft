// An array of interface instances of two dimensions (IEEE 1800-2023 23.3.3.5): elements by name,
// each instance of an array of modules takes one row by position from the left, a port of two
// dimensions takes the whole array.
interface iface_arr_dims_bus (
    input logic en
);
  logic [3:0] d;
  modport snk(input d, input en);
endinterface

module iface_arr_dims_row (
    iface_arr_dims_bus.snk r[1:0],
    output logic [7:0] y
);
  assign y = {r[1].d, r[0].d};
endmodule

module iface_arr_dims_all (
    iface_arr_dims_bus.snk p[1:0][0:1],
    output logic [15:0] y,
    output logic [7:0] z
);
  assign y = {p[1][0].d, p[1][1].d, p[0][0].d, p[0][1].d};
  iface_arr_dims_row r (.r(p[0]), .y(z));
endmodule

module iface_arr_dims (
    input logic [15:0] b,
    output logic [15:0] y_rows,
    output logic [15:0] y_rows_rev,
    output logic [15:0] y_two,
    output logic [15:0] y_all,
    output logic [7:0] y_all_row
);
  iface_arr_dims_bus m[0:1][3:2] (.en(1'b1));
  assign m[0][3].d = b[15:12];
  assign m[0][2].d = b[11:8];
  assign m[1][3].d = b[7:4];
  assign m[1][2].d = b[3:0];
  iface_arr_dims_row rw[0:1] (.r(m), .y(y_rows));
  iface_arr_dims_row rr[1:0] (.r(m), .y(y_rows_rev));
  assign y_two = {m[1][2].d, m[1][3].d, m[0][2].d, m[0][3].d};
  iface_arr_dims_all al (.p(m), .y(y_all), .z(y_all_row));
endmodule
