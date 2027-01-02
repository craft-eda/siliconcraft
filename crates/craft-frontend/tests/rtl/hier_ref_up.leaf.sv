// The child of `hier_ref_up`: it reads a signal of its parent by an upward name (IEEE 1800-2023
// 23.8): the first part of the name is the name of an enclosing module.
module hier_ref_up_leaf (
    output logic o
);
  assign o = hier_ref_up.s;
endmodule
