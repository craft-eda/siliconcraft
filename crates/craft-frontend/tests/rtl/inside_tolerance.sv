// A tolerance range in inside is a feature of IEEE 1800-2023, which the worker compiles
// with; the exchange has no form for it, so it is a record of its own row.
module inside_tolerance (
    input  logic [3:0] a,
    output logic       y
);
  assign y = a inside {[4'd5 +/- 4'd2]};
endmodule
