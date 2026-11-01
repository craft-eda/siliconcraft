// An unpacked struct on a port.
typedef struct {
  logic [3:0] f;
  logic [3:0] g;
} s_t;
module init_struct_port (input s_t a, output logic [3:0] y);
  assign y = a.f;
endmodule
