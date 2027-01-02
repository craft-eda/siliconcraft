// Two processes write different elements of one array on different clock edges: no memory, the
// ports of one memory share one clock. The array stays an array register.
module mem_two_edges (
    input  logic       clk,
    input  logic       we_p,
    input  logic       we_n,
    input  logic [7:0] d_p,
    input  logic [7:0] d_n,
    input  logic [1:0] raddr,
    output logic [7:0] rdata
);
  logic [7:0] mem [0:3];

  always_ff @(posedge clk) if (we_p) mem[0] <= d_p;
  always_ff @(negedge clk) if (we_n) mem[1] <= d_n;

  assign rdata = mem[raddr];
endmodule
