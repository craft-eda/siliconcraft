// Streaming concatenations of unpacked arrays (IEEE 1800-2023 11.4.14.1): element by element in
// the order of `foreach` (12.7.3), the leftmost declared element first.
module stream_aggr (
    input logic [15:0] a,
    output logic [15:0] y_desc,
    output logic [15:0] y_asc,
    output logic [15:0] y_rev,
    output logic [15:0] y_to_desc,
    output logic [15:0] y_to_asc,
    output logic [15:0] y_un_arr
);
  logic [3:0] desc[3:0];
  logic [3:0] asc[0:3];
  assign desc[3] = a[15:12];
  assign desc[2] = a[11:8];
  assign desc[1] = a[7:4];
  assign desc[0] = a[3:0];
  assign asc[0] = a[15:12];
  assign asc[1] = a[11:8];
  assign asc[2] = a[7:4];
  assign asc[3] = a[3:0];
  assign y_desc = {>>{desc}};
  assign y_asc = {>>{asc}};
  assign y_rev = {<<4{asc}};
  logic [3:0] tdesc[3:0];
  logic [3:0] tasc[0:3];
  logic [3:0] uarr[0:3];
  assign tdesc = {>>{a}};
  assign tasc = {<<4{a}};
  assign {<<2{uarr}} = a;
  assign y_to_desc = {tdesc[3], tdesc[2], tdesc[1], tdesc[0]};
  assign y_to_asc = {tasc[0], tasc[1], tasc[2], tasc[3]};
  assign y_un_arr = {uarr[0], uarr[1], uarr[2], uarr[3]};
endmodule
