// A wired-and net.
module tristate_wand (
    input  logic [3:0] a,
    input  logic [3:0] b,
    output wand  [3:0] w
);
  assign w = a;
  assign w = b;
endmodule
