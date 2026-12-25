// A gated clock from an instance into a two-state port, beside a three-state driver: the
// conversion of the clock is no operator.
module tristate_two_state_clock_gate (
    input  logic clk,
    input  logic en,
    output logic gclk
);
  logic l;
  always_latch if (!clk) l <= en;
  assign gclk = clk & l;
endmodule

module tristate_two_state_clock_leaf (
    input  bit         ck,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge ck) q <= d;
endmodule

module tristate_two_state_clock (
    input  logic       clk,
    input  logic       en,
    input  logic [3:0] d,
    output logic [3:0] q,
    output wire        p
);
  logic g;
  tristate_two_state_clock_gate u_gate (.clk, .en, .gclk(g));
  tristate_two_state_clock_leaf u_leaf (.ck(g), .d, .q);
  assign p = en ? d[0] : 1'bz;
endmodule
