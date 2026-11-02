// A function of an interface is an error when a call reaches it. The same interface with the
// function and no call is fine (`iface_func_unused`).
interface iface_func_if;
  logic v;
  function automatic logic inv(logic a);
    return ~a;
  endfunction
  modport m(input v);
endinterface

module iface_func (
    input  logic x,
    output logic y
);
  iface_func_if b ();
  assign b.v = x;
  assign y = b.inv(b.v);
endmodule
