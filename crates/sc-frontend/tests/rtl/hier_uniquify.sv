// A hierarchy where the same definition is instantiated with different parameter values and
// with the same values twice: the definition `leaf` is in a second source file.
module hier_uniquify (
    input  logic [7:0] a,
    output logic [7:0] y8a,
    output logic [7:0] y8b,
    output logic [3:0] y4
);
  leaf #(.W(8)) u0 (.d(a), .q(y8a));
  leaf #(.W(8)) u1 (.d(~a), .q(y8b));
  leaf #(.W(4)) u2 (.d(a[3:0]), .q(y4));
endmodule
