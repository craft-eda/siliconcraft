// A port named `p.v` next to the interface port `p` is a different name from the signal `v` of
// the interface port: the names of the flattened ports are escaped like the names of variables.
interface iface_escape_if;
  logic v;
  logic \x.y ;
  modport m(output v, \x.y );
endinterface

module iface_escape_leaf (
    iface_escape_if.m p,
    input logic \p.v ,
    input logic \p.x.y
);
  assign p.v = \p.v ;
  assign p.\x.y = \p.x.y ;
endmodule

module iface_escape (
    input logic a,
    output logic y,
    output logic z
);
  logic \b.v ;
  iface_escape_if b ();
  iface_escape_leaf l (
      .p(b),
      .\p.v (a),
      .\p.x.y (a)
  );
  assign \b.v = ~a;
  assign y = b.v ^ \b.v ;
  assign z = b.\x.y ;
endmodule
