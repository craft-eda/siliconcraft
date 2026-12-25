// A variable that copies a net of a three-state driver and is written in part under a condition: the
// conditional reads the net.
module tristate_partial (
    input  logic        e,
    input  logic        c,
    input  logic [31:0] a,
    output logic [31:0] y
);
  wire [31:0] pad;
  assign pad = e ? a : 'z;
  always_comb begin
    y = pad;
    if (c) y[3:0] = 4'd0;
  end
endmodule
