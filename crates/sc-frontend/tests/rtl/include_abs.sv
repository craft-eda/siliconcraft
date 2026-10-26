// An include with an absolute path is refused, so the host is never read.
module include_abs (
    input  logic a,
    output logic y
);
`include "/etc/hostname"
  assign y = a;
endmodule
