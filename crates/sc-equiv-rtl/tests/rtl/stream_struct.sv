// Streaming concatenations of unpacked structs (IEEE 1800-2023 11.4.14.1): the members in the
// order of their declaration, also inside an unpacked array; and of an array of two dimensions.
module stream_struct (
    input logic [15:0] a,
    output logic [15:0] y_st,
    output logic [15:0] y_st_rev,
    output logic [15:0] y_to_st,
    output logic [15:0] y_un_st,
    output logic [15:0] y_arr_st,
    output logic [15:0] y_from_st,
    output logic [15:0] y_md
);
  typedef struct {
    logic [2:0] x;
    logic [4:0] y;
    logic [7:0] z;
  } st_t;
  typedef struct {
    logic [2:0] x;
    logic [4:0] y;
  } half_t;
  st_t st, tst, ust;
  half_t hs[0:1];
  assign st.x = a[15:13];
  assign st.y = a[12:8];
  assign st.z = a[7:0];
  assign y_st = {>>{st}};
  assign y_st_rev = {<<3{st}};
  assign tst = {<<8{a}};
  assign {<<8{ust}} = a;
  assign hs = {>>{a}};
  assign {>>{y_from_st}} = st;
  logic [3:0] md[1:0][0:1];
  assign md[1][0] = a[15:12];
  assign md[1][1] = a[11:8];
  assign md[0][0] = a[7:4];
  assign md[0][1] = a[3:0];
  assign y_md = {>>{md}};
  assign y_to_st = {tst.x, tst.y, tst.z};
  assign y_un_st = {ust.x, ust.y, ust.z};
  assign y_arr_st = {hs[0].x, hs[0].y, hs[1].x, hs[1].y};
endmodule
