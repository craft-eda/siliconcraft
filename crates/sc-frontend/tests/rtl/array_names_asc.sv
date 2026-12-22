// The flops of an unpacked array [0:3] are named by the index of the element: one write with a
// computed index, one read with a computed index and a read of each end by a constant index.
module array_names_asc (
    input  logic       clk,
    input  logic       we,
    input  logic [2:0] waddr,
    input  logic [2:0] raddr,
    input  logic [1:0] wdata,
    output logic [1:0] rdata,
    output logic [1:0] first,
    output logic [1:0] last
);
  logic [1:0] mem [0:3];

  always_ff @(posedge clk) begin
    if (we) mem[waddr] <= wdata;
  end

  assign rdata = mem[raddr];
  assign first = mem[0];
  assign last  = mem[3];
endmodule
