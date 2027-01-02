// A function of an interface that nothing calls is not an error, as in a module.
interface iface_func_unused_if;
  logic v;
  function automatic logic inv(logic a);
    return ~a;
  endfunction
  modport m(input v);
endinterface

module iface_func_unused (
    input  logic x,
    output logic y
);
  iface_func_unused_if b ();
  assign b.v = x;
  assign y = b.v;
endmodule
