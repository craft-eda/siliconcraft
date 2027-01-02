// A packed array is not an unpacked array: its register keeps the order of the bits.
module array_names_packed (
    input  logic       clk,
    input  logic       we,
    input  logic [1:0] waddr,
    input  logic [1:0] raddr,
    input  logic [1:0] wdata,
    output logic [1:0] rdata,
    output logic [1:0] first,
    output logic [1:0] last
);
  logic [3:0][1:0] mem;

  always_ff @(posedge clk) begin
    if (we) mem[waddr] <= wdata;
  end

  assign rdata = mem[raddr];
  assign first = mem[3];
  assign last  = mem[0];
endmodule
