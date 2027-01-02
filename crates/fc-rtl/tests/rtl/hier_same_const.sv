// Continuous assignments of the same defined constant to the same bits of a variable, one per
// iteration of a generate loop (IEEE 1800-2023 6.5 forbids several continuous assignments to a
// variable; the check merges them with a warning, as synthesis does).
module hier_same_const (input logic a, output logic [1:0] y, output logic z);
  logic [1:0] t;
  for (genvar i = 0; i < 2; i++) begin : g
    assign t = '{default: 'b0};
  end
  assign y = t;
  assign z = a;
endmodule
