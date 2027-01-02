// The iterations of a loop with a run-time bound that lie past the end of the vector write
// nothing (IEEE 1800-2023 11.5.1); a part select that is partly inside writes the bits inside.
module loop_rt_past (
  input  logic [2:0]  h,
  input  logic [15:0] s,
  output logic [4:0]  y,
  output logic [3:0]  z
);
  always_comb begin
    y = '0;
    z = '0;
    for (int i = 0; i <= h; i++) begin
      y[i*2 +: 2] = s[i*2 +: 2];
      z[i] = ~s[i];
    end
  end
endmodule
