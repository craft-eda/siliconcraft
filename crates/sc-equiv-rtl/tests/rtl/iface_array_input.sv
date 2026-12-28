// Input ports of an interface that are unpacked arrays (IEEE 1800-2023 25.3, 23.3.3, 7.6): each
// element takes the element of the connection at its position from the left, whatever the indices.
interface iface_array_input_if (
    input logic [3:0] a[0:2],
    input logic [1:0] b[1:0][0:1],
    input logic       en
);
  logic [3:0] sum;
  assign sum = en ? a[0] ^ {b[1][0], b[0][1]} : a[2];
  modport use_mp(input a, b, sum);
endinterface

module iface_array_input_leaf (
    iface_array_input_if.use_mp p,
    input  logic [1:0] k,
    output logic [3:0] y,
    output logic [3:0] s
);
  assign y = p.a[k] ^ {p.b[k[0]][k[1]], p.b[0][0]};
  assign s = p.sum;
endmodule

module iface_array_input (
    input  logic [11:0] d,
    input  logic [7:0]  e,
    input  logic        en,
    input  logic [1:0]  k,
    output logic [3:0]  y,
    output logic [3:0]  s,
    output logic [3:0]  z
);
  logic [3:0] x[2:0];
  logic [1:0] w[0:1][1:0];
  assign x = '{d[11:8], d[7:4], d[3:0]};
  assign w = '{'{e[7:6], e[5:4]}, '{e[3:2], e[1:0]}};
  iface_array_input_if u (
      .a(x),
      .b(w),
      .en
  );
  iface_array_input_leaf l (
      .p(u),
      .k(k == 2'd3 ? 2'd0 : k),
      .y,
      .s
  );
  assign z = u.a[1];
endmodule
