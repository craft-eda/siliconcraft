// Registers of parts of the elements of an unpacked array: the halves of each element are written
// by two processes, as the fill buffers of a cache store the beats of a line, and one element of a
// two-dimensional array has a part that is written alone.
module array_part_names (
    input  logic       clk,
    input  logic [7:0] d,
    output logic [7:0] q,
    output logic [2:0] r
);
  logic [7:0] mem[2];
  logic [7:0] m[1:0][0:2];
  for (genvar k = 0; k < 2; k++) begin : g_e
    for (genvar b = 0; b < 2; b++) begin : g_b
      always_ff @(posedge clk) mem[k][b*4+:4] <= d[b*4+:4];
    end
  end
  always_ff @(posedge clk) m[1][2][5:3] <= d[2:0];
  assign q = mem[0];
  assign r = m[1][2][5:3];
endmodule
