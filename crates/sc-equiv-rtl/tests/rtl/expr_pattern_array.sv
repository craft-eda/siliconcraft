// Assignment patterns of unpacked array targets (IEEE 1800-2023 10.9.1): the first declared
// element is in the most significant bits, whatever the direction of the range.
typedef struct packed { logic [3:0] hi; logic [3:0] lo; } up_t;
module expr_pattern_array (
  input  logic [3:0] a,
  input  logic [3:0] b,
  input  logic [3:0] c,
  input  logic [3:0] d,
  input  logic [7:0] v,
  output logic [3:0] o_asc [0:3],
  output logic [3:0] o_desc [3:0],
  output logic [7:0] o_def [3],
  output logic [3:0] o_zero [2],
  output up_t o_st [2],
  output logic [3:0] o_2d [2][2],
  output logic [3:0] o_rep [4]
);
  assign o_asc = '{a, b, c, d};
  assign o_desc = '{a, b, c, d};
  assign o_def = '{default: v};
  assign o_zero = '{default: 'b0};
  assign o_st = '{default: v};
  assign o_2d = '{'{a, b}, '{c, d}};
  assign o_rep = '{2{a, b}};
endmodule
