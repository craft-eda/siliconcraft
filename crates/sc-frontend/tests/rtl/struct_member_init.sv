// Member initial values of an unpacked struct (IEEE 1800-2023 7.2.2). A read of an array of
// such structs with an invalid index gives each member its initial value (Table 7-1), or the
// value of its type when it has none: 0 for a two-state member and x for a four-state one. A
// variable of the type starts with the initial values.
module struct_member_init (
    input  logic [1:0] ri,
    input  logic [7:0] wd,
    output bit   [7:0] a_out,
    output logic [7:0] b_out,
    output bit   [7:0] c_out,
    output logic [7:0] d_out,
    output bit   [7:0] ua_out,
    output logic [7:0] ub_out,
    output bit   [7:0] uc_out,
    output bit   [7:0] e0_out,
    output bit   [7:0] e1_out
);
  typedef struct {
    bit   [7:0] a = 8'h5a;
    logic [7:0] b = 8'hc3;
    bit   [7:0] c;
    logic [7:0] d;
    bit   [7:0] e[0:1] = '{8'h11, 8'h22};
  } entry_t;

  entry_t mem[0:1];
  assign mem[0] = '{a: wd, b: wd, c: wd, d: wd, e: '{wd, wd}};
  assign mem[1] = '{a: ~wd, b: ~wd, c: ~wd, d: ~wd, e: '{~wd, ~wd}};

  assign a_out = mem[ri].a;
  assign b_out = mem[ri].b;
  assign c_out = mem[ri].c;
  assign d_out = mem[ri].d;
  assign e0_out = mem[ri].e[0];
  assign e1_out = mem[ri].e[1];

  // Only `c` is driven: `a` and `b` read their initial values.
  entry_t u;
  assign u.c = wd;
  assign ua_out = u.a;
  assign ub_out = u.b;
  assign uc_out = u.c;
endmodule
