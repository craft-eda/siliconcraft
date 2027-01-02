// An invalid design: an undeclared name and a bad part select. slang reports errors, and the
// exchange holds placeholders for the invalid nodes. A frontend must not lower it.
module invalid_node (
    input  logic [3:0] a,
    output logic [3:0] y,
    output logic [3:0] z
);
  assign y = a & undeclared_name;
  always_comb begin
    z = a;
    if (nothing_here) z = ~a;
  end
endmodule
