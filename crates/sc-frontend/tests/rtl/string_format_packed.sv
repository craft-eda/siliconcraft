// `$sformat` into a packed variable writes bits, so it is not dropped.
module string_format_packed (
    input  logic [3:0]  a,
    output logic [31:0] y
);
  always_comb $sformat(y, "%0d", a);
endmodule
