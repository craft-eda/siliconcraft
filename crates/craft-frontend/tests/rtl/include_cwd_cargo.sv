// A relative include of a file that exists next to the worker must not read it.
module include_cwd_cargo (
    input  logic a,
    output logic y
);
`include "Cargo.toml"
  assign y = a;
endmodule
