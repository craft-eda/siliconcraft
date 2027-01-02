// An absolute path that a macro builds is refused like one that is written out.
`define HOST_FILE "/etc/hostname"
module include_macro_abs (
    input  logic a,
    output logic y
);
`include `HOST_FILE
  assign y = a;
endmodule
