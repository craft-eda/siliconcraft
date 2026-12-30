// slang marks a `force` of a streaming concatenation invalid and only warns, and the mark spreads
// to the block around it: each one is an error of the worker, because the block would be missing
// from the design.
module invalid_without_error (
    input  logic [3:0] a,
    output logic [3:0] y,
    output logic [3:0] z
);
  always_comb begin
    y = a;
    if (a[0]) force {>>{y}} = 4'd0;
  end
  always_comb begin
    z = ~a;
    force {<<{z}} = a;
  end
endmodule
