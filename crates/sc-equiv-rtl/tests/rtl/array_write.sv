// A write into an array through a computed index (IEEE 1800-2023 11.5.1): the element the
// index names changes; an index outside the array writes nothing.
module array_write (
    input  logic [1:0] i,
    input  logic [7:0] v,
    output logic [7:0] o0,
    output logic [7:0] o1,
    output logic [7:0] o2
);
  logic [7:0] mem[3];
  always_comb begin
    mem[0] = 8'h10;
    mem[1] = 8'h11;
    mem[2] = 8'h12;
    mem[i] = v;
  end
  assign o0 = mem[0];
  assign o1 = mem[1];
  assign o2 = mem[2];
endmodule
