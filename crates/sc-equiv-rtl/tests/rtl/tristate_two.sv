// Two continuous drivers of one net resolve by Table 6-2 (IEEE 1800-2023 6.6.1).
module tristate_two (
    input  logic       ea,
    input  logic       eb,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output wire  [3:0] bus
);
  assign bus = ea ? a : 'z;
  assign bus = eb ? b : 'z;
endmodule
