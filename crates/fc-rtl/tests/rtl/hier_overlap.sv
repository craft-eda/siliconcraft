// Two continuous assignments that share only bit 1 (IEEE 1800-2023 10.3.2).
module hier_overlap (input logic [2:0] a, input logic [1:0] b, output wire [3:0] y);
  assign y[3:1] = a;
  assign y[1:0] = b;
endmodule
