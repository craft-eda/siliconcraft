// A net of a three-state driver converted to a two-state type (IEEE 1800-2023 6.11.2): a z does not
// pass the conversion, so the variable is no copy of the net.
module tristate_two_state (
    input  logic        e,
    input  logic [31:0] a,
    output bit   [31:0] y
);
  wire [31:0] pad;
  bit [31:0] v;
  assign pad = e ? a : 'z;
  always_comb v = pad;
  assign y = v;
endmodule
