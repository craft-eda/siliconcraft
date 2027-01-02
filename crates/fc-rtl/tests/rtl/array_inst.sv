// An instance array: one instance for each element, named u[i] by the declared range; the
// connection of a vector is split across the instances, the first instance taking the most
// significant bits (IEEE 1800-2023 23.3.3.5). The unpacked array port is one port for each
// element.
module array_leaf (
    input  logic [3:0] a,
    input  logic [3:0] arr[2],
    output logic [3:0] y
);
  assign y = ~a ^ arr[1];
endmodule

module array_inst (
    input  logic [11:0] x,
    input  logic [3:0]  z [2],
    output logic [11:0] y
);
  array_leaf u[5:3] (.a(x), .arr(z), .y(y));
endmodule
