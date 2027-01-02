// A memory that two plain `always` procedures write at one clock edge, the second with what it
// reads from the memory. Both write with nonblocking assignments, so the read takes the value
// from before the edge, and the later procedure wins where both write one element.
module array_reg_ports (
    input  logic       clk,
    input  logic [1:0] a,
    input  logic [1:0] b,
    input  logic [7:0] x,
    output logic [7:0] q
);
  logic [7:0] mem [0:3];

  always @(posedge clk) mem[a] <= x;
  always @(posedge clk) mem[b] <= mem[a];

  assign q = mem[b];
endmodule
