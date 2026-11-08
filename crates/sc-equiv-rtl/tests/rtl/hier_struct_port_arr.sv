// A top port that is an unpacked array of unpacked structs: one port for each leaf.
typedef struct {
  logic       c;
  logic [1:0] d;
} hier_struct_port_arr_t;
module hier_struct_port_arr (
    input  hier_struct_port_arr_t a[2],
    output logic [2:0] y
);
  assign y = {a[0].c, a[1].d};
endmodule
