// A path into a named block of a procedure of the same module is a local name: the variable is
// the module's own, so there is no error.
module hier_ref_block (
    input  logic a,
    output logic y
);
  always_comb begin : blk
    static logic v;
    v = a;
    y = blk.v;
  end
endmodule
