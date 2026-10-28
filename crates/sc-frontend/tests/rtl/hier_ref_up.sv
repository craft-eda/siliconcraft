// A read of a signal of an enclosing instance by an upward name in logic that is synthesised.
module hier_ref_up (
    input  logic s,
    output logic y
);
  hier_ref_up_leaf u (.o(y));
endmodule
