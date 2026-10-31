// Registers of an unpacked array are named by the declared indices: a descending range and a
// two-dimensional array with a descending and an ascending range (IEEE 1800-2023 7.4.2).
module array_names (
    input  logic       clk,
    input  logic [7:0] d,
    output logic [7:0] q,
    output logic [7:0] r
);
  logic [7:0] mem[2:0];
  logic [7:0] m[1:0][0:2];
  always_ff @(posedge clk) begin
    mem[2] <= d;
    mem[1] <= mem[2];
    mem[0] <= mem[1];
    m[1][2] <= d;
    m[0][0] <= m[1][2];
  end
  assign q = mem[0];
  assign r = m[0][0];
endmodule
