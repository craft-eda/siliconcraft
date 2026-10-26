// An absolute path is refused the same way whether the host has the file or not.
module include_abs_nope (
    input  logic a,
    output logic y
);
`include "/etc/hostnope"
  assign y = a;
endmodule
