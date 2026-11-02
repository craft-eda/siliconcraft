// A member of `inside` that is not a constant and may be x: its x bits would be wildcards.
module subprog_inside_x (
    input  logic       sel,
    input  logic [3:0] a,
    input  logic [3:0] c,
    output logic       r
);
  logic [3:0] b;
  assign b = sel ? c : 4'bx;
  assign r = a inside {b};
endmodule
