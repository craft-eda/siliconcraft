// A stream operand or source that is not packed is an error of its own: an unpacked array, an
// unpacked structure, and a target that is an unpacked array.
module stream_unpacked (
    input  logic [7:0]  arr[2],
    input  logic [15:0] v,
    output logic [15:0] y_arr,
    output logic [15:0] y_struct,
    output logic [7:0]  tgt[2]
);
  typedef struct {
    logic [7:0] f;
    logic [7:0] g;
  } pair_t;
  pair_t s;
  assign s = '{f: v[7:0], g: v[15:8]};
  assign y_arr = {>>{arr}};
  assign y_struct = {>>{s}};
  assign tgt = {>>{v}};
endmodule
