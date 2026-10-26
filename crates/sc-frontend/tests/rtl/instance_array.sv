// An array of instances: the exchange holds one instance per element, named like `u[0]`.
module instance_array (
    input  logic [3:0] a,
    output logic [3:0] y
);
  inv1 u [3:0] (.d(a), .q(y));
endmodule
