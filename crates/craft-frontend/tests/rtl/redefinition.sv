// A name declared twice in one scope: an error of the worker, so two variables never share a
// name.
module redefinition (
    input  logic a,
    output logic y
);
  reg v;
  wire v;
  assign y = a;
endmodule
