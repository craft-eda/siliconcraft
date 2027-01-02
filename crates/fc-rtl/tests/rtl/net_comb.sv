// The gold of the netlist run tests: two combinational outputs.
module net_comb (input logic a, input logic b, input logic c, output logic y, output logic z);
  assign y = (a & b) ^ c;
  assign z = ~(a | b);
endmodule
