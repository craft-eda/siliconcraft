// Two ports that reach one interface instance are an error of that instance only: the module
// connected to two instances is fine, so the pattern of the instances is part of its shape.
interface iface_alias_pattern_if;
  logic a;
  logic b;
  modport src(output a, input b);
  modport mon(input a, b);
endinterface

module iface_alias_pattern_leaf (
    iface_alias_pattern_if.src s,
    iface_alias_pattern_if.mon m,
    output logic y
);
  assign s.a = m.b;
  assign y = m.a;
endmodule

module iface_alias_pattern (
    input logic x,
    output logic y0,
    output logic y1
);
  iface_alias_pattern_if i ();
  iface_alias_pattern_if j ();
  assign i.b = x;
  assign j.b = x;
  iface_alias_pattern_leaf l0 (
      .s(i),
      .m(j),
      .y(y0)
  );
  iface_alias_pattern_leaf l1 (
      .s(i),
      .m(i),
      .y(y1)
  );
endmodule
