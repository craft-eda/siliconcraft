// Drive strengths of the only driver of a net (IEEE 1800-2023 10.3.4, 28.11, 28.12): nothing
// competes with it, so its strength decides nothing.
module strength_single (
    input  logic [3:0] d,
    output wire  [3:0] a,
    output wire  [3:0] c,
    output wire  [3:0] e
);
  assign (weak0, pull1) a = d;
  wire (pull0, strong1) n = ~d[0];
  assign c = {d[3:1], n};
  // Two drivers of different bits.
  assign (weak0, weak1) e[1:0] = d[1:0];
  assign (supply0, supply1) e[3:2] = d[3:2] ^ 2'b01;
endmodule
