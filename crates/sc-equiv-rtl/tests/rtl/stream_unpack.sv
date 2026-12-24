// Streaming concatenations as the target of an assignment (IEEE 1800-2023 11.4.14.3): the
// reverse operation of the pack, the bits of a wider source taken from its left end.
module stream_unpack (
    input logic [7:0] a,
    input logic [11:0] w,
    output logic [7:0] y_r1,
    output logic [7:0] y_r2,
    output logic [7:0] y_l1,
    output logic [7:0] y_l3,
    output logic [4:0] y_hi,
    output logic [2:0] y_lo,
    output logic [4:0] y_rhi,
    output logic [2:0] y_rlo,
    output logic [7:0] y_more,
    output logic [7:0] y_trip,
    output logic [7:0] y_both,
    output logic [7:0] y_part,
    output logic [4:0] y_nhi,
    output logic [6:0] y_nlo,
    output bit [7:0] y_two_state
);
  assign {<<{y_r1}} = a;
  assign {<<2{y_r2}} = a;
  assign {>>{y_l1}} = a;
  assign {>>3{y_l3}} = a;
  assign {>>{y_hi, y_lo}} = a;
  assign {<<4{y_rhi, y_rlo}} = a;
  assign {>>{y_more}} = w;
  logic [7:0] t;
  assign t = {<<2{a}};
  assign {<<2{y_trip}} = t;
  assign {<<4{y_both}} = {<<5{a}};
  assign {<<2{y_part[3:0], y_part[7:4]}} = a;
  assign {<<4{y_nhi, {<<1{y_nlo}}}} = w;
  assign {<<2{y_two_state}} = a;
endmodule
