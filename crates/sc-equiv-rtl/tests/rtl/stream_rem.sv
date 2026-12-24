// A target of `<<` whose width is no multiple of the slice size: tools read the standard in two
// ways, so the mapping refuses it.
module stream_rem (
    input logic [7:0] a,
    output logic [7:0] y
);
  assign {<<3{y}} = a;
endmodule
