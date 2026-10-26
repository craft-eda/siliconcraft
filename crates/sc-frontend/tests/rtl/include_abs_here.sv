// An absolute path is refused the same way whether the host has the file or not.
module include_abs_here (
    input  logic a,
    output logic y
);
`include "/etc/hostname"
  assign y = a;
endmodule
