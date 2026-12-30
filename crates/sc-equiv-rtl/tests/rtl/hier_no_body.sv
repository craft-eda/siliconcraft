// Modules without a body: `hier_no_body_cell` stands for a cell that nothing binds, `hier_no_body_probe`
// has no output, `hier_no_body_tie` starts its output from a value and `hier_no_body_wrap` has an instance.
module hier_no_body_cell #(parameter int unsigned N = 2) (input logic [N-1:0] a, output logic [N-1:0] y);
endmodule

module hier_no_body_probe (input logic a);
endmodule

module hier_no_body_tie (output logic y = 1'b1);
endmodule

module hier_no_body_wrap (input logic [1:0] a, output logic [1:0] y);
  hier_no_body_cell u_cell (.a(a), .y(y));
endmodule

module hier_no_body (
  input  logic [1:0] a,
  output logic [1:0] y,
  output logic       t
);
  hier_no_body_wrap u_wrap (.a(a), .y(y));
  hier_no_body_probe u_probe (.a(a[0]));
  hier_no_body_tie u_tie (.y(t));
endmodule
