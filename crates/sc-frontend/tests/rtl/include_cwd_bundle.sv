// The request itself is in the working directory of the worker, and must not be read either.
module include_cwd_bundle (
    input  logic a,
    output logic y
);
`include "bundle.json"
  assign y = a;
endmodule
