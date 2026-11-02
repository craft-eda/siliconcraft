// The smallest design in which an x clock edge decides the result of the sign-off check (the
// third part of `cargo xtask bench sec --model-check`; used as RTL and as netlist).
//
// `en_q` has no reset, so in the RTL it starts at x. It drives the clock gate, so the gated
// clock of `qq` has an edge that may or may not happen in the first cycle, and `qq` (reset to 0)
// may or may not take `d`. The truth is that `qq` is x then, and an x in the RTL matches any
// value of the netlist. If the edge detector of `clk2fflogic` counts an x clock as "no edge",
// the RTL side holds the defined value 0 and the netlist side, whose `en_q` starts at 1, shows
// a difference that does not exist. `bench/reference/models/clk2fflogic_edge.v` removes that.
module x_clock_edge (
    input  clk,
    input  rst_n,
    input  en_in,
    input  d,
    output q
);
  reg en_q;
  always @(posedge clk) en_q <= en_in;
  wire gclk;
  sky130_fd_sc_hd__dlclkp_1 u_icg (
      .CLK (clk),
      .GATE(en_q),
      .GCLK(gclk)
  );
  reg qq;
  always @(posedge gclk or negedge rst_n) if (!rst_n) qq <= 1'b0;
  else qq <= d;
  assign q = qq;
endmodule
