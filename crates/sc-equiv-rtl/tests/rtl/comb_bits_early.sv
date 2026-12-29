// `$bits` and the array query functions of the variable that the block assigns: they read its type, not
// its value (IEEE 1800-2023 20.6.2, 20.7), so nothing is read before it is assigned.
module comb_bits_early (
    input  logic [3:0] a,
    input  logic       en,
    output logic [3:0] y,
    output logic [3:0] z
);
  always_comb y = a & {$bits(y) {en}};

  always_comb begin
    for (int i = 0; i < $bits(z); i++) z[i] = a[$high(z)-i] ^ en;
  end
endmodule
