// A two-dimensional array of interface instances connected to a two-dimensional array port.
interface iface_array2d_if;
  logic v;
  modport m(output v);
endinterface

module iface_array2d_tx (
    iface_array2d_if.m p[2][3],
    input logic [5:0] x
);
  for (genvar i = 0; i < 2; i++) begin : gi
    for (genvar j = 0; j < 3; j++) begin : gj
      assign p[i][j].v = x[i*3+j];
    end
  end
endmodule

module iface_array2d (
    input logic [5:0] x,
    output logic y
);
  iface_array2d_if g[2][3] ();
  iface_array2d_tx t (
      .p(g),
      .x(x)
  );
  assign y = g[0][0].v ^ g[1][2].v;
endmodule
