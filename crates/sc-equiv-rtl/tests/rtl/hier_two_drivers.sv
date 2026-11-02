// Two continuous assignments to one bit (IEEE 1800-2023 10.3.2, 6.5).
module hier_two_drivers (input logic a, input logic b, output logic y);
  assign y = a;
  assign y = b;
endmodule
