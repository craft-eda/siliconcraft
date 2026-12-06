// A register file that is also read as one flat vector: the array stays an array register and
// the flat reader sees a cast of it.
module array_reg_flat_read (
    input  logic        clk,
    input  logic        we,
    input  logic [1:0]  waddr,
    input  logic [1:0]  raddr,
    input  logic [7:0]  wdata,
    output logic [7:0]  rdata,
    output logic [31:0] flat
);
  logic [7:0] mem [0:3];

  always_ff @(posedge clk) begin
    if (we) mem[waddr] <= wdata;
  end

  assign rdata = mem[raddr];
  assign flat  = {mem[3], mem[2], mem[1], mem[0]};
endmodule
