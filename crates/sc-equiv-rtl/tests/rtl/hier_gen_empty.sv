// A loop generate construct that runs no iteration (IEEE 1800-2023 27.4): the array has no
// block, so nothing of it is in the design. A second loop with iterations stays read.
module hier_gen_empty #(parameter int N = 0) (input logic [3:0] a, output logic [3:0] y);
  for (genvar i = 0; i < N; i++) begin : none
    wire w = a[i];
    assign y[i] = ~w;
  end
  for (genvar j = 0; j < 4; j++) begin : some
    assign y[j] = a[j];
  end
endmodule
