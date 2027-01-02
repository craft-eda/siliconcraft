// A bit of an element written at a computed place inside the element: one port whose mask is
// the bit that the index names. A combinational process reads the memory too.
module mem_bit_write (
    input  logic       clk,
    input  logic       we,
    input  logic [1:0] a,
    input  logic [2:0] j,
    input  logic       b,
    input  logic [1:0] raddr,
    output logic [7:0] rdata,
    output logic [7:0] rdata_comb
);
  logic [7:0] mem [0:3];

  always_ff @(posedge clk) if (we) mem[a][j] <= b;

  assign rdata = mem[raddr];

  always_comb begin
    rdata_comb = mem[raddr] ^ 8'h55;
  end
endmodule
