// A device file by its absolute path: refused, and not read (it would never end).
module include_dev_zero (
    input  logic a,
    output logic y
);
`include "/dev/zero"
  assign y = a;
endmodule
