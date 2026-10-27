// An output argument of a static task that a path does not assign would be copied out with the
// value of the previous call (IEEE 1800-2023 13.3.2): RTL0258.
module static_output_path (
    input  logic a,
    output logic y
);
  task t(input logic x, output logic o);
    if (x) o = 1'b0;
  endtask

  always_comb t(a, y);
endmodule
