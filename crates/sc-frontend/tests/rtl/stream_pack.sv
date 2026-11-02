// Streaming concatenation as a source (IEEE 1800-2023 11.4.14): left to right and right to
// left, with slice sizes 1, 4 and 8, sizes that do not divide the width, and a size that is
// not smaller than the width.
module stream_pack (
    input  logic [15:0] a,
    input  logic [5:0]  s6,
    input  logic [9:0]  s10,
    output logic [15:0] right,
    output logic [15:0] left1,
    output logic [15:0] left4,
    output logic [15:0] left8,
    output logic [5:0]  odd4,
    output logic [9:0]  odd3,
    output logic [15:0] whole
);
  assign right = {>>{a}};
  assign left1 = {<<{a}};
  assign left4 = {<<4{a}};
  assign left8 = {<<8{a}};
  assign odd4  = {<<4{s6}};
  assign odd3  = {<<3{s10}};
  assign whole = {<<16{a}};
endmodule
