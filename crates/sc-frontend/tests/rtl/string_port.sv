// A string port is part of the interface of the module, so it is not dropped.
module string_port (
    input  string      label,
    input  logic [3:0] a,
    output logic [3:0] y
);
  assign y = a;
endmodule
