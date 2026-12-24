// A constant stream with x bits: they stay in a four-state target and are 0 in a two-state one
// (IEEE 1800-2023 6.11.2).
module stream_two_const (
    output logic [7:0] y4,
    output bit [7:0] y2
);
  assign y4 = {<<4{8'bx01x_0101}};
  assign y2 = {<<4{8'bx01x_0101}};
endmodule
