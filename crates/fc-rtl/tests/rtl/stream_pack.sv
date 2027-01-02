// Streaming concatenations as the source of an assignment (IEEE 1800-2023 11.4.14.1 and
// 11.4.14.2): order, slice size, the remainder of the leftmost block, several operands, nesting,
// zero fill on the right of a wider target, operands of other types and signs.
module stream_pack (
    input logic [7:0] a,
    input logic [2:0] b,
    input logic signed [3:0] s,
    output logic [7:0] y_r1,
    output logic [7:0] y_r2,
    output logic [7:0] y_r3,
    output logic [7:0] y_r4,
    output logic [7:0] y_r8,
    output logic [7:0] y_r9,
    output logic [7:0] y_l1,
    output logic [7:0] y_l3,
    output logic [10:0] y_two,
    output logic [10:0] y_two_l,
    output logic [15:0] y_wide,
    output logic [15:0] y_wide_l,
    output logic signed [15:0] y_wide_s,
    output logic [10:0] y_nest,
    output logic [10:0] y_nest_l,
    output logic [7:0] y_nest_same,
    output logic [15:0] y_bytes,
    output logic [15:0] y_type,
    output logic [0:7] y_asc,
    output logic [7:0] y_sel,
    output logic [15:0] y_cat,
    output logic [15:0] y_const,
    output bit [7:0] y_two_state,
    output logic [7:0] y_tern
);
  localparam int N = 3;
  typedef logic [3:0] nib_t;
  assign y_r1 = {<<{a}};
  assign y_r2 = {<<2{a}};
  assign y_r3 = {<<N{a}};
  assign y_r4 = {<<4{a}};
  assign y_r8 = {<<8{a}};
  assign y_r9 = {<<9{a}};
  assign y_l1 = {>>{a}};
  assign y_l3 = {>>3{a}};
  assign y_two = {<<3{a, b}};
  assign y_two_l = {>>{a, b}};
  assign y_wide = {<<3{a, b}};
  assign y_wide_l = {>>{s}};
  assign y_wide_s = {<<{s}};
  assign y_nest = {<<4{b, {<<{a}}}};
  assign y_nest_l = {>>{b, {<<3{a}}}};
  assign y_nest_same = {<<4{{<<{a}}}};
  assign y_bytes = {<<byte{a, s, 4'b1001}};
  assign y_type = {<<nib_t{a, a}};
  assign y_asc = {<<3{a}};
  assign y_sel = {<<2{a[6:1], b[1:0]}};
  assign y_cat = {<<5{{a, b}, 5'b10110}};
  assign y_const = {<<4{16'h1234}};
  assign y_two_state = {<<3{a}};
  assign y_tern = {<<{b[0] ? a : 8'h0f}};
endmodule
