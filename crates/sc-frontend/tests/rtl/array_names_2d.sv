// The flops of an array with two unpacked dimensions of mixed direction are named by the two
// indexes: the first dimension picks the row, the second the element of the row.
module array_names_2d (
    input  logic       clk,
    input  logic       we,
    input  logic [1:0] waddr,
    input  logic [1:0] raddr,
    input  logic [1:0] wdata,
    output logic [1:0] rdata,
    output logic [1:0] e30,
    output logic [1:0] e01,
    output logic [1:0] e12
);
  logic [1:0] mem [3:0][0:2];

  always_ff @(posedge clk) begin
    if (we) mem[waddr][waddr[0]] <= wdata;
  end

  assign rdata = mem[raddr][raddr[0]];
  assign e30 = mem[3][0];
  assign e01 = mem[0][1];
  assign e12 = mem[1][2];
endmodule
