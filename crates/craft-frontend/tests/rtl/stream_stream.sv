// A streaming concatenation on both sides of an assignment (the sizes must be equal), and
// streams inside a target.
module stream_stream (
    input  logic [15:0] a,
    input  logic [7:0]  b,
    output logic [7:0]  hi,
    output logic [7:0]  lo,
    output logic [3:0]  n0,
    output logic [3:0]  n1,
    output logic [3:0]  n2,
    output logic [3:0]  n3
);
  assign {>>{hi, lo}} = {<<8{a}};
  assign {<<4{{<<{n0}}, {>>{n1, n2}}, n3}} = {>>{b, b}};
endmodule
