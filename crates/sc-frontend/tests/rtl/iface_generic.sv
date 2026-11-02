// A generic interface port takes any interface, so the declaration does not say which signals
// the module has as ports. It is an error with its own code.
interface iface_generic_if;
  logic a;
  logic b;
  modport m(input a, output b);
endinterface

module iface_generic_leaf (
    interface.m p
);
  assign p.b = p.a;
endmodule

module iface_generic (
    input  logic a,
    output logic b
);
  iface_generic_if i ();
  assign i.a = a;
  iface_generic_leaf l (.p(i));
  assign b = i.b;
endmodule
