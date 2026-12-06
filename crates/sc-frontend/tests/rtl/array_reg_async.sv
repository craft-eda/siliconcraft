// A register file with an asynchronous reset: the reset value is an array constant.
module array_reg_async (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       we,
    input  logic [1:0] waddr,
    input  logic [1:0] raddr,
    input  logic [7:0] wdata,
    output logic [7:0] rdata
);
  logic [7:0] mem [0:3];

  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) mem <= '{default: '0};
    else if (we) mem[waddr] <= wdata;
  end

  assign rdata = mem[raddr];
endmodule
