// Elements of interface and module instance arrays are named by their declared index, whatever
// the direction of the range, and the elements of a connection go to the elements of an array
// port by position, left to left: `a[0]` is the left element of `a[0:1]`, so it is `p[1]` of
// the port `p[1:0]`, and the slice `c[1:2]` goes to `p[3:2]`.
interface iface_desc_if;
  logic v;
  modport m(output v);
endinterface

module iface_desc_one (
    output logic o
);
  assign o = 1'b1;
endmodule

module iface_desc_leaf (
    iface_desc_if.m p[1:0],
    input logic [1:0] x
);
  assign p[1].v = x[1];
  assign p[0].v = x[0];
endmodule

module iface_desc_leaf3 (
    iface_desc_if.m p[3:2],
    input logic [1:0] x
);
  assign p[3].v = x[1];
  assign p[2].v = x[0];
endmodule

module iface_desc (
    input logic [1:0] x,
    output logic [3:0] y,
    output logic [1:0] w,
    output logic z
);
  iface_desc_if a[0:1] ();
  iface_desc_if c[4] ();
  iface_desc_if d[1:0] ();
  iface_desc_if e[1:0] ();
  iface_desc_leaf m (
      .p(e),
      .x(x)
  );
  iface_desc_leaf l (
      .p(a),
      .x(x)
  );
  iface_desc_leaf3 k (
      .p(c[1:2]),
      .x(x)
  );
  assign d[1].v = x[1];
  assign d[0].v = 1'b0;
  assign z = d[1].v;
  assign y = {a[0].v, a[1].v, c[1].v, c[2].v};
  iface_desc_one u[1:0] (.o(w));
endmodule
