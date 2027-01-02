// A write to some bits of one element of an array: the element is read, its bits replaced, and
// the element written back. Only those bits are read.
module array_reg_part (
    input  logic       clk,
    input  logic       we,
    input  logic [1:0] waddr,
    input  logic [1:0] raddr,
    input  logic [3:0] wdata,
    output logic [3:0] rdata
);
  logic [7:0] mem [0:3];

  always_ff @(posedge clk) begin
    if (we) mem[waddr][3:0] <= wdata;
  end

  assign rdata = mem[raddr][3:0];
endmodule
