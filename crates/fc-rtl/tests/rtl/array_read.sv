// Reads of an unpacked array: a constant index, a computed index, an index outside the array
// (IEEE 1800-2023 11.5.1: x for a four-state element, 0 for a two-state one).
module array_read (
    input  logic [1:0] i,
    input  logic [7:0] a,
    input  logic [7:0] b,
    input  logic [7:0] c,
    output logic [7:0] k1,
    output logic [7:0] dyn,
    output logic [7:0] oob,
    output bit   [7:0] two,
    output logic [7:0] full4
);
  logic [7:0] mem[3];
  bit   [7:0] tw [3];
  assign mem[0] = a;
  assign mem[1] = b;
  assign mem[2] = c;
  assign tw[0] = a;
  assign tw[1] = b;
  assign tw[2] = c;
  logic [7:0] full[4];
  assign full[0] = a;
  assign full[1] = b;
  assign full[2] = c;
  assign full[3] = a;
  assign full4 = full[i];
  assign k1 = mem[1];
  assign dyn = mem[i];
  assign oob = mem[3];
  assign two = tw[i];
endmodule
