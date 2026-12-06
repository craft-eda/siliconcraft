// A two-dimensional unpacked array written at a computed row and a computed column.
module array_reg_2d (
    input  logic       clk,
    input  logic       we,
    input  logic       row,
    input  logic [1:0] col,
    input  logic [3:0] wdata,
    output logic [3:0] rdata
);
  logic [3:0] grid [0:1][0:2];

  always_ff @(posedge clk) begin
    if (we) grid[row][col] <= wdata;
  end

  assign rdata = grid[row][col];
endmodule
