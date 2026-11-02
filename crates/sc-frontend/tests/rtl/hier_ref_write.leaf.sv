// The child of `hier_ref_write`: `x` is a net that its parent drives by a hierarchical name.
module hier_ref_write_leaf (
    output logic o
);
  wire x;
  assign o = x;
endmodule
