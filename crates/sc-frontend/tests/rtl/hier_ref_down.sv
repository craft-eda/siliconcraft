// A read of a signal inside an instance by a hierarchical name (IEEE 1800-2023 23.6) in logic
// that is synthesised. The worker names the path in an error of its own.
module hier_ref_down (
    input  logic clk,
    input  logic d,
    output logic y,
    output logic z
);
  hier_ref_down_leaf u (.clk(clk), .d(d), .o(z));
  assign y = u.q;
endmodule
