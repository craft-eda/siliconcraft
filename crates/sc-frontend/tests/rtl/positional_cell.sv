// A positional connection to an undefined module has no pin name: the worker reports an error.
module positional_cell (
    input  logic a,
    output logic y
);
  UNKNOWN_CELL u0 (a, y);
endmodule
