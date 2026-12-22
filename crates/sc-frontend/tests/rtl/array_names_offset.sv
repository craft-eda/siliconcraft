// The flops of an unpacked array [6:1] are named by the index of the element: one write with a
// computed index, one read with a computed index and a read of each end by a constant index.
module array_names_offset (
    input  logic       clk,
    input  logic       we,
    input  logic [2:0] waddr,
    input  logic [2:0] raddr,
    input  logic [1:0] wdata,
    output logic [1:0] rdata,
    output logic [1:0] first,
    output logic [1:0] last
);
  logic [1:0] mem [6:1];

  always_ff @(posedge clk) begin
    if (we) mem[waddr] <= wdata;
  end

  assign rdata = mem[raddr];
  assign first = mem[6];
  assign last  = mem[1];
endmodule
