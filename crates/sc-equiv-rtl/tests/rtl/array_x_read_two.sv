// A read of a two-state array through an index that may be x: refused with its position.
module array_x_read_two (input logic a, output bit [7:0] y);
  bit [7:0] mem[4];
  logic [1:0] i;
  assign i = {a, 1'bx};
  assign mem[0] = 8'd1;
  assign mem[1] = 8'd2;
  assign mem[2] = 8'd3;
  assign mem[3] = 8'd4;
  assign y = mem[i];
endmodule
