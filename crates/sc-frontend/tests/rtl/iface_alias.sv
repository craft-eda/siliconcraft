// Two ports of one module that reach the same signals of an interface instance would be two
// ports of the module for one signal: an error with its own code.
interface iface_alias_if;
  logic a;
  logic b;
  modport src(output a, input b);
  modport mon(input a, b);
endinterface

module iface_alias_leaf (
    iface_alias_if.src s,
    iface_alias_if.mon m,
    output logic y
);
  assign s.a = m.b;
  assign y = m.a;
endmodule

module iface_alias (
    output logic y
);
  iface_alias_if i ();
  assign i.b = 1'b1;
  iface_alias_leaf l (
      .s(i),
      .m(i),
      .y(y)
  );
endmodule
