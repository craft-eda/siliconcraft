// foreach over unpacked arrays is unrolled; an unpacked array is a port, one port for each
// element.
module array_foreach (
    input  logic [7:0] a,
    input  logic [7:0] p [2],
    output logic [7:0] y [4],
    output logic [7:0] z,
    output logic [15:0] o2
);
  logic [7:0] mem[4];
  logic [3:0] g  [2][2];
  always_comb begin
    foreach (mem[k]) mem[k] = a + 8'(k);
    z = p[0] ^ p[1];
    foreach (mem[k]) z ^= mem[k];
    foreach (g[i, j]) g[i][j] = 4'(i * 2 + j);
    o2 = {g[1][1], g[1][0], g[0][1], g[0][0]};
  end
  assign y = mem;
endmodule
