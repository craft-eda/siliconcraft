// Several operands of different widths and types in one stream, and the ways to give the slice
// size: a number, a type, a typedef, a parameter and a constant expression. The slice size
// of a left to right stream is ignored (11.4.14.2).
typedef logic [7:0] byte_t;
typedef struct packed {
  logic [3:0] hi;
  logic [3:0] lo;
} nib_t;
typedef enum logic [1:0] {
  RED,
  GREEN,
  BLUE
} color_t;

module stream_operands #(
    parameter int SLICE = 4
) (
    input  logic [7:0]  a,
    input  logic [3:0]  b,
    input  logic        c,
    input  nib_t        n,
    input  color_t      k,
    input  logic [1:0][7:0] pa,
    output logic [12:0] mix_right,
    output logic [12:0] mix_left,
    output logic [15:0] by_byte,
    output logic [15:0] by_typedef,
    output logic [15:0] by_param,
    output logic [15:0] by_expr,
    output logic [9:0]  by_enum,
    output logic [7:0]  ignored,
    output logic [15:0] by_array
);
  assign mix_right  = {>>{a, b, c}};
  assign mix_left   = {<<4{a, b, c}};
  assign by_byte    = {<<byte{a, n}};
  assign by_typedef = {<<byte_t{a, n}};
  assign by_param   = {<<SLICE{a, n}};
  assign by_expr    = {<<(SLICE / 2){a, n}};
  assign by_enum    = {<<2{k, n}};
  assign ignored    = {>>4{a}};
  assign by_array   = {<<8{pa}};
endmodule
