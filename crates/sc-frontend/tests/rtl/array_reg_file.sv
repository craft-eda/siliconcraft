// A register file: one write port with an enable, one read port. The array is one register of
// array type that holds through its own output.
module array_reg_file (
    input  logic       clk,
    input  logic       we,
    input  logic [1:0] waddr,
    input  logic [1:0] raddr,
    input  logic [7:0] wdata,
    output logic [7:0] rdata
);
  logic [7:0] mem [0:3];

  always_ff @(posedge clk) begin
    if (we) mem[waddr] <= wdata;
  end

  assign rdata = mem[raddr];
endmodule
