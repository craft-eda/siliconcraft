// A member of an interface read through an interface instance is a use of the construct
// `hierarchical name`, not the error for a read into another instance.
interface hier_ref_interface_if;
  logic v;
endinterface

module hier_ref_interface (
    input  logic a,
    output logic y
);
  hier_ref_interface_if i ();
  assign i.v = a;
  assign y = i.v;
endmodule
