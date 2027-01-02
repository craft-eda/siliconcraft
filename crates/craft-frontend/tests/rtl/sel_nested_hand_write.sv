// The smallest write of a select above a select with a computed index, for a check by hand: a
// part of two bits in the row that k picks, the start s of the part is computed. For s = 1 the
// part sticks out of its row by one bit, which is not written and does not reach the next row
// (IEEE 1800-2023 11.5.1).
module sel_nested_hand_write (
    input  logic [1:0][1:0] m,
    input  logic            k,
    input  logic            s,
    input  logic [1:0]      d,
    output logic [1:0][1:0] y
);
  always_comb begin
    y = m;
    y[k][s+:2] = d;
  end
endmodule
