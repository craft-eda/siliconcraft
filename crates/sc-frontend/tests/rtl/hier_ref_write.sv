// A continuous assignment to a signal inside an instance by a hierarchical name: a write, not a
// read. It is the same error as a read (`RTL0416`).
module hier_ref_write (
    input  logic a,
    output logic y
);
  hier_ref_write_leaf u (.o(y));
  assign u.x = a;
endmodule
