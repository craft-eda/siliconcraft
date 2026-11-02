// Enum values, constant system calls and assignment patterns of packed targets.
package pk;
  typedef enum logic [2:0] {PE0, PE1 = 3'd5, PE2} pe_t;
endpackage
typedef enum logic [2:0] {K0, K1 = 3'd5, K2} ke_t;
typedef enum int {I0 = -2, I1 = 7} ie_t;
typedef struct packed { logic [3:0] hi; logic [3:0] lo; } sp_t;
typedef struct packed { logic f; logic [2:0] g; logic [3:0] h; } s3_t;
typedef logic [3:0][1:0] pa_t;
typedef struct packed { bit [3:0] hi; bit [3:0] lo; } sb_t;
typedef struct packed { logic [3:0] x, y; } in_t;
typedef struct packed { in_t i; logic [7:0] z; } out_t;
module expr_const #(
  parameter int N = 20
) (
  input  logic [3:0] a,
  input  logic [3:0] b,
  input  logic [3:0] c,
  input  logic [3:0] d,
  input  logic [7:0] v,
  input  ke_t e,
  input  logic f,
  output logic [2:0] o_enum, o_pkg, o_cmp,
  output logic [7:0] o_ie,
  output logic [7:0] o_clog2, o_bits, o_size, o_high, o_low, o_bitsv,
  output sp_t o_named, o_pos, o_def, o_const_def, o_swap,
  output s3_t o_mixed,
  output sp_t o_def_wide,
  output pa_t o_pa, o_pa_def, o_pa_rep, o_pa_rep2,
  output sb_t o_def_two,
  output out_t o_nest,
  output logic [1:0][1:0][3:0] o_arr
);
  assign o_enum = K1;
  assign o_pkg = pk::PE2;
  assign o_cmp = (e == K2) ? 3'd1 : 3'd0;
  assign o_ie = I0;
  assign o_clog2 = $clog2(N);
  assign o_bits = $bits(sp_t);
  assign o_bitsv = $bits(a);
  assign o_size = $size(pa_t);
  assign o_high = $high(a);
  assign o_low = $low(a);
  assign o_named = '{hi: a, lo: b};
  assign o_pos = '{a, b};
  assign o_swap = '{lo: a, hi: b};
  assign o_def = '{hi: a, default: b};
  assign o_const_def = '{default: 4'h5};
  assign o_mixed = '{f: f, g: a[2:0], h: b};
  assign o_def_wide = '{hi: a, default: f};
  assign o_pa = '{a[1:0], b[1:0], c[1:0], d[1:0]};
  assign o_pa_def = '{default: a[1:0]};
  assign o_pa_rep = '{4{a[1:0]}};
  assign o_pa_rep2 = '{2{a[1:0], b[1:0]}};
  assign o_def_two = '{hi: 4'h1, default: b};
  assign o_nest = '{default: v};
  assign o_arr = '{default: v};
endmodule
