// The gold of the netlist run test with cells that have two outputs: a full adder, a half adder
// whose carry is open, and a full adder whose sum is open.
module net_adders (input logic a, input logic b, input logic c, input logic d,
                   output logic s, output logic co, output logic hs, output logic co2);
  assign s = a ^ b ^ c;
  assign co = (a & b) | (a & c) | (b & c);
  assign hs = c ^ d;
  assign co2 = (a & b) | (a & d) | (b & d);
endmodule
