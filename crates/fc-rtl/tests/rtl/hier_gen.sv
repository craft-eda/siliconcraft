// Generate blocks: names, a reference into a generate loop block and into a named conditional
// block of the same body, an unnamed block, a loop with an instance, a block that is not
// instantiated (IEEE 1800-2023 27.3, 27.4, 27.6, 23.6).
module hier_gen_leaf (input logic d, output logic q);
  assign q = ~d;
endmodule

module hier_gen (input logic [3:0] a, output logic [3:0] y, output logic z, output logic q,
                 output logic r, output logic [3:0] s);
  for (genvar i = 0; i < 4; i++) begin : g
    wire w = a[i];
    assign y[i] = ~w;
    hier_gen_leaf u (.d(a[i]), .q(s[i]));
  end
  if (1) begin : blk
    wire t = a[0];
  end
  if (1) begin
    wire u = a[1];
    assign r = u;
  end
  if (0) begin : off
    wire dead = a[2];
  end
  assign z = g[2].w;
  assign q = blk.t;
endmodule
