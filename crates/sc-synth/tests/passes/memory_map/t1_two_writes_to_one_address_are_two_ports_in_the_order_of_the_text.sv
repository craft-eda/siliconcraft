// Source of the ops in the .sw file of the same name: two writes to one address are two write
// ports, the later one in the text has the higher priority. Cut down to 4 rows of 2 bits.
module t1 (
  input  logic       clk, we1, we2,
  input  logic [1:0] a, ra, d1, d2,
  output logic [1:0] q
);
  logic [1:0] mem [0:3];
  always_ff @(posedge clk) begin
    if (we1) mem[a] <= d1;
    if (we2) mem[a] <= d2;
  end
  assign q = mem[ra];
endmodule
