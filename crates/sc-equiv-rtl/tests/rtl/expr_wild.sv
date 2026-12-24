// The right operand of a wildcard comparison written as a concatenation of literals and signals
// (IEEE 1800-2023 11.4.6, 11.4.12): its x and z bits are wildcards.
`define WILD_OP {2'b??, 3'b010, `WILD_LO}
`define WILD_LO 3'b1?0
module expr_wild (
  input  logic [7:0] a,
  input  logic       b,
  input  logic [3:0] s,
  output logic       y_cat,
  output logic       y_ne,
  output logic       y_repl,
  output logic       y_ext,
  output logic       y_ext_sig,
  output logic       y_sig,
  output logic       y_sig_ne,
  output logic       y_and
);
  assign y_cat  = a ==? `WILD_OP;
  assign y_ne   = a !=? `WILD_OP;
  assign y_repl = a ==? {2{1'b?, {2{1'b1}}, 1'b0}};
  // The concatenation has 6 bits: the two bits above it are 0 (11.8.2).
  assign y_ext  = a ==? {3'bx01, 3'b?1?};
  // Signals without an x between the wildcards.
  bit [3:0] m;
  assign m = s;
  assign y_ext_sig = a ==? {m[1:0], 3'b?1?};
  assign y_sig    = a ==? {m[3:2], 2'b?1, m[1], 3'bzz0};
  assign y_sig_ne = a !=? {m[3:2], 2'b?1, m[1], 3'bzz0};
  assign y_and = b & (a ==? {5'b1???0, 3'b11?});
endmodule
