// A module that instantiates itself with a deeper parameter: slang stops at its instance
// depth limit, and the diagnostics say the list is incomplete.
module recursive_instance #(
    parameter int D = 0
) (
    input  logic a,
    output logic y
);
  recursive_instance #(D + 1) u (.a(a), .y(y));
endmodule
