`timescale 1ns/1ps
module tb;
  reg clk = 0;
  reg [3:0] cnt = 0;
  reg a = 0;
  reg u = 0;
  reg [7:0] sh = 8'h01;
  wire g = a ^ clk;
  always #5 clk = ~clk;
  always @(posedge clk) begin
    cnt <= cnt + 1;
    sh <= {sh[6:0], sh[7]};
    a <= ~a & cnt[0];
  end
  initial begin
    #50 u = 1;
    #20 u = 0;
  end
  initial begin
    $dumpfile(`DUMPFILE);
    $dumpvars(0, tb);
    #100 $finish;
  end
endmodule
