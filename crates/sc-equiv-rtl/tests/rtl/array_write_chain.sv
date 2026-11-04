// A write through two computed indices and a member of a packed struct (IEEE 1800-2023 11.5.1,
// 7.4.5): the one field of the one element changes; an index outside its array writes nothing.
module array_write_chain (
    input  logic [1:0] i,
    input  logic       j,
    input  logic [3:0] v,
    output logic [4:0] o00,
    output logic [4:0] o01,
    output logic [4:0] o10,
    output logic [4:0] o11
);
  typedef struct packed {
    logic       valid;
    logic [3:0] target;
  } entry_t;
  entry_t d[2][2];
  always_comb begin
    d[0][0] = 5'b00001;
    d[0][1] = 5'b00010;
    d[1][0] = 5'b00100;
    d[1][1] = 5'b01000;
    d[i][j].valid = 1'b1;
    d[i][j].target = v;
  end
  assign o00 = d[0][0];
  assign o01 = d[0][1];
  assign o10 = d[1][0];
  assign o11 = d[1][1];
endmodule
