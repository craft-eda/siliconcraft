// An array port connected to an array of another size, and a scalar port connected to an
// array.
interface iface_mismatch_if;
  logic a;
  modport m(input a);
  modport n(output a);
endinterface

module iface_mismatch_leaf (
    iface_mismatch_if.m p[2],
    iface_mismatch_if.m q
);
endmodule

module iface_mismatch ();
  iface_mismatch_if i[3] ();
  iface_mismatch_leaf l (
      .p(i),
      .q(i)
  );
endmodule
