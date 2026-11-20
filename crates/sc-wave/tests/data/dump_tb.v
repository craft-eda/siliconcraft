`timescale 1ns/1ps
module tb;
  reg clk = 0;
  reg [3:0] cnt = 0;
  reg a = 0;
  reg u;
  reg [7:0] sh = 8'h01;
  reg [8*64-1:0] file;
  wire g = a ^ clk;
  wire z = (cnt == 4'd3) ? 1'bz : cnt[0];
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
    if (!$value$plusargs("dump=%s", file)) file = "t.vcd";
    $dumpfile(file);
    $dumpvars(0, tb.g, tb.z, tb.a, tb.clk, tb.cnt, tb.sh, tb.u);
    #30 $dumpoff; #30 $dumpon; #40 $finish;
  end
endmodule
