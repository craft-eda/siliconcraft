// A variable nothing drives reads its initialiser (6.8), else the default of Table 6-7.
module init_undriven (output logic [3:0] a, output logic [3:0] b, output bit [3:0] c, output bit [3:0] d);
  logic [3:0] va = 4'd5;
  logic [3:0] vb;
  bit [3:0] vc;
  bit [3:0] vd = 4'd9;
  assign a = va;
  assign b = vb;
  assign c = vc;
  assign d = vd;
endmodule
