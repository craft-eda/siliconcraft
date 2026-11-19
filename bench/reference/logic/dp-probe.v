// The datapath probe of the logic oracle: exponent difference, clamped shift amount, right
// shifter, sticky bit, 54-bit add and compare. `dp-probe.aig` is this module lowered by the
// command in `inputs.toml`.
module dp(input [10:0] ea, input [10:0] eb, input [52:0] ma, input [52:0] mb,
          output [53:0] sum, output sticky, output gt);
  wire [11:0] d = {1'b0,ea} - {1'b0,eb};
  wire [5:0] amt = d[11] ? 6'd0 : ((|d[10:6]) ? 6'd63 : d[5:0]);
  wire [52:0] sh = mb >> amt;
  assign sticky = |(mb & ((53'd1 << amt) - 53'd1));
  assign sum = {1'b0,ma} + {1'b0,sh};
  assign gt = ma > sh;
endmodule
