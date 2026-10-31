// An index that may be x into a two-state array cannot keep the elements free of x.
module array_x_index_two (output bit [7:0] y);
  logic [1:0] i;
  assign i = 2'bx0;
  bit [7:0] mem[3];
  always_comb begin
    mem[0] = 8'd1;
    mem[1] = 8'd2;
    mem[2] = 8'd3;
    mem[i] = 8'd9;
  end
  assign y = mem[0];
endmodule
