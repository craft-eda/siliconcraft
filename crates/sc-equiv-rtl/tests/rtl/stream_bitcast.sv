// A bit-stream cast (IEEE 1800-2023 6.24.3) of a value that is no streaming concatenation is
// refused.
module stream_bitcast (
    input logic [7:0] a,
    output logic [7:0] y
);
  typedef logic [7:0] w_t;
  logic [3:0] m[0:1];
  assign m[0] = a[7:4];
  assign m[1] = a[3:0];
  assign y = w_t'(m);
endmodule
