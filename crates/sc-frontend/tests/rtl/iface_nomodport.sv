// An interface port with no modport has signals with no direction, so it is an error with its
// own code. The same interface through a port with a modport is fine.
interface iface_nomodport_if;
  logic a;
  logic b;
  modport m(input a, output b);
endinterface

module iface_nomodport_leaf (
    iface_nomodport_if p
);
  assign p.b = p.a;
endmodule

module iface_nomodport (
    input  logic a,
    output logic b
);
  iface_nomodport_if i ();
  assign i.a = a;
  iface_nomodport_leaf l (.p(i));
  assign b = i.b;
endmodule
