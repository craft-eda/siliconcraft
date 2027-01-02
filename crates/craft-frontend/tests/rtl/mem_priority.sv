// Two writes of one process that may hit one element: the later one wins, so the second port
// has the higher priority.
module mem_priority (
    input  logic       clk,
    input  logic       we0,
    input  logic       we1,
    input  logic [1:0] a0,
    input  logic [1:0] a1,
    input  logic [7:0] d0,
    input  logic [7:0] d1,
    input  logic [1:0] raddr,
    output logic [7:0] rdata
);
  logic [7:0] mem [0:3];

  always_ff @(posedge clk) begin
    if (we0) mem[a0] <= d0;
    if (we1) mem[a1] <= d1;
  end

  assign rdata = mem[raddr];
endmodule
