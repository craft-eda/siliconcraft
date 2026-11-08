// A part select of a memory element at a computed element index (IEEE 1800-2023 7.4.5, 11.5.1):
// a masked write of the element; an index outside the array writes nothing.
module array_write_elem_part (
    input  logic       clk,
    input  logic [2:0] addr,
    input  logic [1:0] be,
    input  logic [7:0] wd,
    output logic [7:0] m0,
    output logic [7:0] m4
);
  logic [7:0] mem[5];
  always @(posedge clk) begin
    for (int i = 0; i < 2; i = i + 1) begin
      if (be[i]) begin
        mem[addr][i*4+:4] <= wd[i*4+:4];
      end
    end
  end
  assign m0 = mem[0];
  assign m4 = mem[4];
endmodule
