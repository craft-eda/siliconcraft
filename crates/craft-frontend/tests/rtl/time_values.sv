// Simulation time is not synthesisable: `$time` and a time literal are unsupported constructs
// (RTL0302), whatever time scale the request gives slang. A plain delay (`ignored_blocks`) is
// ignored with a note and changes nothing.
module time_values (
    input  logic [7:0]  a,
    output logic [7:0]  y,
    output logic [63:0] t,
    output logic        same
);
  localparam time P = 10ns;
  assign y = a;
  always_comb t = $time;
  assign same = (P == 10);
endmodule
