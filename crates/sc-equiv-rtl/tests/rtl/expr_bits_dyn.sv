// `$bits` of a type without a fixed size (IEEE 1800-2023 20.6.2: the bits it holds at that time).
module expr_bits_dyn (
    input  logic [6:0]  a,
    output logic [31:0] o_vec,
    output logic [31:0] o_queue,
    output logic [31:0] o_dyn,
    output logic [31:0] o_str
);
  logic [7:0] q[$];
  logic [7:0] d[];
  string s;
  assign o_vec   = $bits(a);
  assign o_queue = $bits(q);
  assign o_dyn   = $bits(d);
  assign o_str   = $bits(s);
endmodule
