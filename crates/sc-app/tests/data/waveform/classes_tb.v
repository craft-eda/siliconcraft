`timescale 1ns/1ps
// A cell model with the pins of an inverter and a name inside it.
module cellm (input A, output Y);
  wire zz;
  assign zz = A;
  assign Y = ~A;
endmodule

// The scope `tb.top` of the trace: nets of the netlist of `power/saif_tests.rs`, an escaped name,
// a bus, a net that nothing drives, a real, and a cell instance whose output pin is the net `n1`.
module dutm;
  reg a = 0;
  wire n1;
  reg n2 = 0;
  reg [1:0] x = 2'b00;
  reg \esc.name  = 0;
  reg [1:0] d = 2'b01;
  reg q;
  initial q = 1'bx;
  real rr;
  cellm u1 (.A(a), .Y(n1));
  initial begin
    rr = 0.0;
    #100 a = 1; n2 = 1; x = 2'b01; \esc.name  = 1; rr = 1.5;
    #200 a = 0; x = 2'b10; d = 2'b10; \esc.name  = 0;
    #200 a = 1; n2 = 0;
    #200 a = 0;
  end
endmodule

module tb;
  reg tbclk = 0;
  reg [8*64-1:0] file;
  dutm top ();
  always #50 tbclk = ~tbclk;
  initial begin
    if (!$value$plusargs("dump=%s", file)) file = "t.vcd";
    $dumpfile(file);
    $dumpvars(1, tb.tbclk);
    $dumpvars(0, tb.top);
    #450 $dumpoff;
    #100 $dumpon;
    #450 $finish;
  end
endmodule
