// The smallest read of a select above a select with a computed index, for a check by hand: a
// part of two bits from the row that k picks, the start s of the part is computed. For s = 1 the
// part sticks out of its row by one bit, which reads x (IEEE 1800-2023 11.5.1).
module sel_nested_hand_read (
    input  logic [1:0][1:0] m,
    input  logic            k,
    input  logic            s,
    output logic [1:0]      y
);
  assign y = m[k][s+:2];
endmodule
