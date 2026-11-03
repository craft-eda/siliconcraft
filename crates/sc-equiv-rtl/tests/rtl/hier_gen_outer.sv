// A loop generate construct whose loop variable is declared outside the loop (IEEE 1800-2023
// 27.4): the generate block array holds the blocks only, the genvar is a member of the
// enclosing scope, as is the one of a second loop in a generate region.
module hier_gen_outer (input logic [3:0] a, output logic [3:0] y, output logic [3:0] z);
  genvar k;
  for (k = 0; k < 4; k++) begin : rev
    assign y[k] = a[3-k];
  end
  generate
    genvar m;
    for (m = 0; m < 4; m++) begin : inv
      wire w = ~a[m];
      assign z[m] = w;
    end
  endgenerate
endmodule
