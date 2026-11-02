// Names with a path that stay inside the module are not instance boundaries: a label of a
// generate block, an element of a loop generate and the name of the module itself resolve like
// local names, with no error.
module hier_ref_local (
    input  logic a,
    output logic y,
    output logic z,
    output logic w
);
  if (1) begin : gen_blk
    logic sig;
    assign sig = a;
  end
  assign y = gen_blk.sig;
  for (genvar i = 0; i < 2; i++) begin : g
    logic x;
    assign x = a;
  end
  assign z = g[1].x;
  logic own;
  assign own = a;
  assign w = hier_ref_local.own;
endmodule
