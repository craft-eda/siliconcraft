// Drivers of parts and bits of one net, a concatenation of drivers, a driver in the false arm
// and a nested driver.
module tristate_bits (
    input  logic       e0,
    input  logic       e1,
    input  logic       e2,
    input  logic [3:0] a,
    output tri   [3:0] y,
    output tri   [3:0] c,
    output tri   [3:0] n,
    output tri   [1:0] f
);
  assign y[0] = e0 ? a[0] : 1'bz;
  assign y[3:1] = e1 ? a[3:1] : 3'bz;
  assign c = {e0 ? a[3:2] : 2'bz, e1 ? a[1:0] : 2'bz};
  assign n = e0 ? (e1 ? a : 4'bz) : 4'bz;
  assign f = e2 ? 2'bz : a[1:0];
endmodule
