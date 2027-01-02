// The result of a static function that a path does not assign would hold the value of the
// previous call (IEEE 1800-2023 13.3.2): RTL0258.
module static_result_path (
    input  logic a,
    output logic y
);
  function logic f(input logic x);
    if (x) f = 1'b1;
  endfunction

  assign y = f(a);
endmodule
