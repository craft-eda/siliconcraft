// A stream that is narrower than its target is widened with zero bits on the right (11.4.14);
// a 4-state stream goes to a 2-state target; a cast of a stream to a type of its width.
typedef logic [15:0] word_t;

module stream_widen (
    input  logic [15:0]        a,
    input  bit [15:0]          two,
    output logic [19:0]        pad_left,
    output logic [19:0]        pad_right,
    output logic signed [19:0] pad_signed,
    output bit [19:0]          pad_two,
    output logic [23:0]        pad_two_from,
    output logic [15:0]        cast_type
);
  assign pad_left     = {<<4{a}};
  assign pad_right    = {>>{a}};
  assign pad_signed   = {>>{a}};
  assign pad_two      = {>>{a}};
  assign pad_two_from = {<<8{two}};
  assign cast_type    = word_t'({<<8{a}});
endmodule
