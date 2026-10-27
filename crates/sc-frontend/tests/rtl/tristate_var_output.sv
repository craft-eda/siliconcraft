// Two instances with a tri-state output that is a variable on one bus; the data of one reads
// an undriven net.
module drv (
    input  logic       en,
    input  logic [3:0] d,
    output logic [3:0] y
);
  assign y = en ? d : 'z;
endmodule

module tristate_var_output (
    input  logic       e0,
    input  logic       e1,
    input  logic [3:0] d1,
    output wire  [3:0] bus
);
  wire [3:0] b;
  drv u0 (.en(e0), .d(b), .y(bus));
  drv u1 (.en(e1), .d(d1), .y(bus));
endmodule
