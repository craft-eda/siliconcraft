// A stream operand with a `with` clause is an error of its own: an array slice in a stream
// needs unpacked arrays in the stream, which the exchange does not carry.
module stream_with (
    input  logic [7:0] arr[4],
    output logic [15:0] y
);
  assign y = {>>{arr with [1:2]}};
endmodule
