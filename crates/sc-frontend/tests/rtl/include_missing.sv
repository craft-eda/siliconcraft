// An include of a name that the request does not hold is slang's own error (RTL0401). The
// host is not read: the worker cannot open any file once it has the request.
module include_missing (
    input  logic a,
    output logic y
);
`include "not_there.svh"
  assign y = a;
endmodule
