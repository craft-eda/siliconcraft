// An unpacked struct port of direction inout stays refused.
typedef struct {
  logic a;
  logic b;
} hier_struct_port_inout_t;
module hier_struct_port_inout (
    inout hier_struct_port_inout_t s,
    output logic y
);
  assign y = s.a;
endmodule
