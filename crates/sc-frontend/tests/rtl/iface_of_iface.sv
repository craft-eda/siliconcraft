// An interface that has an interface port is connected to another interface, which is part of
// the module that declares it and has no port to cross: an error with its own code.
interface iface_of_iface_in;
  logic a;
  modport m(input a);
endinterface

interface iface_of_iface_out (
    iface_of_iface_in.m x
);
  logic b;
  assign b = x.a;
endinterface

module iface_of_iface (
    input  logic a,
    output logic b
);
  iface_of_iface_in i ();
  assign i.a = a;
  iface_of_iface_out o (.x(i));
  assign b = o.b;
endmodule
