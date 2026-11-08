// Unpacked struct ports of the top: one port for each leaf, named as synthesis names it.
typedef struct {
  logic       a;
  logic [3:0] b[2];
} hier_struct_port_top_t;
module hier_struct_port_top (
    input  hier_struct_port_top_t s,
    output hier_struct_port_top_t o,
    output logic [3:0] y
);
  assign y = s.a ? s.b[0] : s.b[1];
  assign o.a = ~s.a;
  assign o.b[0] = s.b[1];
  assign o.b[1] = s.b[0] ^ 4'b0001;
endmodule
