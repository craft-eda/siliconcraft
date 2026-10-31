// A string literal used as a constant: 8 bits per character (IEEE 1800-2023 5.9).
module subprog_string (
    input  logic [15:0] a,
    output logic        m,
    output logic [23:0] s
);
  assign m = (a == "AB");
  assign s = "xyz";
endmodule
