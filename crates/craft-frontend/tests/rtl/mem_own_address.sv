// Two memories, each written at its own address under its own enable by one process, and read
// at their own addresses. Each array is a memory with one write port.
module mem_own_address (
    input  logic       clk,
    input  logic       we_a,
    input  logic       we_b,
    input  logic [1:0] addr_a,
    input  logic [2:0] addr_b,
    input  logic [1:0] raddr,
    input  logic [7:0] wdata,
    output logic [7:0] rdata_a,
    output logic [3:0] rdata_b
);
  logic [7:0] mem_a [0:3];
  logic [3:0] mem_b [0:7];

  always_ff @(posedge clk) begin
    if (we_a) mem_a[addr_a] <= wdata;
    if (we_b) mem_b[addr_b] <= wdata[3:0];
  end

  assign rdata_a = mem_a[raddr];
  assign rdata_b = mem_b[raddr[1:0]];
endmodule
