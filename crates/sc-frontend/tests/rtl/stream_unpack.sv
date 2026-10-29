// A streaming concatenation as an assignment target (11.4.14.3): the stream is unpacked into
// its operands from the most significant bits of the source, a wider source gives up its
// right-most bits, and the slice size reorders as it does when packing.
module stream_unpack (
    input  logic [15:0] v,
    input  logic [19:0] wide,
    input  logic [9:0]  ten,
    output logic [15:0] u_right,
    output logic [15:0] u_left1,
    output logic [15:0] u_left4,
    output logic [15:0] u_left8,
    output logic [3:0]  p,
    output logic [7:0]  q,
    output logic [3:0]  r,
    output logic [9:0]  u_odd,
    output logic [3:0]  m,
    output logic [5:0]  n,
    output logic [7:0]  k,
    output logic [7:0]  l,
    output logic [11:4] sel,
    output logic [3:0]  seq
);
  assign {>>{u_right}} = v;
  assign {<<{u_left1}} = v;
  assign {<<4{u_left4}} = v;
  assign {<<8{u_left8}} = v;
  // 4 + 8 + 4 bits are taken from the 20: the 4 right-most bits of the source are dropped.
  assign {>>{p, q, r}} = wide;
  assign {<<3{u_odd}} = ten;
  assign {<<4{m, n}} = ten;
  // An operand that is a part select, cut into two runs by the slice size.
  assign {<<4{sel[11:4], seq}} = wide[19:8];
  always_comb begin
    {<<{k}} = v[15:8];
    {>>{l}} = v[7:0];
  end
endmodule
