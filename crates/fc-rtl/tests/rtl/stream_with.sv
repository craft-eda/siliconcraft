// A `with` range of a streaming concatenation (IEEE 1800-2023 11.4.14.4) is refused.
module stream_with (
    input logic [31:0] a,
    output logic [15:0] y
);
  logic [7:0] m[0:3];
  assign m = {>>{a}};
  assign y = {<<8{m with [1+:2]}};
endmodule
