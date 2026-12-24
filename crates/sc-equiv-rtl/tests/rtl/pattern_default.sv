// Assignment patterns of unpacked structs, and a `default` setter over members that are an enum,
// a packed union or an unpacked struct (IEEE 1800-2023 10.9.1, 10.9.2). A `default` that is no
// value of the enum is read in the compatibility mode of the options file only.
module pattern_default (
  input  logic [3:0]  a,
  input  logic [2:0]  b,
  input  logic        c,
  output logic [12:0] y_enum,
  output logic [12:0] y_ones,
  output logic [12:0] y_cut,
  output logic [9:0]  y_un,
  output logic [9:0]  y_un_def,
  output logic [9:0]  y_pos,
  output logic [9:0]  y_zero,
  output logic [9:0]  y_proc,
  output logic [7:0]  y_arr
);
  typedef enum logic [2:0] { E0, E1, E2, E7 = 3'd7 } e_t;
  typedef union packed {
    logic [3:0] raw;
    struct packed { logic [1:0] hi; logic [1:0] lo; } f;
  } u_t;
  typedef struct packed {
    logic [1:0] n;
    e_t         e;
    u_t         u;
    e_t   [0:0] es;
    logic       last;
  } p_t;
  typedef struct packed {
    logic [1:0]      n;
    logic [2:0]      e;
    u_t              u;
    logic [2:0][0:0] es;
    logic            last;
  } o_t;
  typedef struct {
    logic [3:0] x;
    e_t         e;
    logic [2:0] z;
  } s_t;
  p_t pe, pc;
  o_t po;
  assign pe = '{n: a[1:0], default: '0};
  assign po = '{last: c, default: '1};
  // A default wider than some members gives its low bits.
  assign pc = '{e: e_t'(b), default: 4'b0110};
  assign y_enum = pe;
  assign y_ones = po;
  assign y_cut  = pc;

  s_t un, def, pos, zero, pr;
  assign un   = '{z: b, x: a, e: e_t'(b)};
  assign def  = '{x: a, default: '0};
  assign pos  = '{a, E2, b};
  assign zero = '{default: '0};
  assign y_un     = {un.x, un.e, un.z};
  assign y_un_def = {def.x, def.e, def.z};
  assign y_pos    = {pos.x, pos.e, pos.z};
  assign y_zero   = {zero.x, zero.e, zero.z} ^ {a, 6'd0};

  always_comb begin
    pr = '{default: 3'b111};
    if (c) pr = '{e: E1, x: ~a, default: '0};
    y_proc = {pr.x, pr.e, pr.z};
  end

  // An array of structs, the first element first.
  s_t arr [2];
  assign arr = '{'{x: a, default: '0}, '{x: ~a, default: 3'd7}};
  assign y_arr = {arr[0].x, arr[1].x} ^ {5'd0, arr[1].z};
endmodule
