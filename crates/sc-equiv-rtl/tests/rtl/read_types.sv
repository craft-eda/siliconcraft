// The sign of every integral type, one declaration each (IEEE 1800-2023 6.11, 6.8, 7.2, 7.3,
// 6.19), and anonymous types and a user net type that are used twice.
module read_types;
  int                 v_int;
  int unsigned        v_uint;
  byte                v_byte;
  byte unsigned       v_ubyte;
  shortint            v_short;
  shortint unsigned   v_ushort;
  longint             v_long;
  longint unsigned    v_ulong;
  integer             v_integer;
  integer unsigned    v_uinteger;
  bit [3:0]           v_bit;
  bit signed [3:0]    v_sbit;
  logic [3:0]         v_logic;
  logic signed [3:0]  v_slogic;
  bit [1:0][3:0]      v_pa;
  bit signed [1:0][3:0] v_spa;
  struct packed { logic a; } v_ps;
  struct packed signed { logic a; } v_pss;
  union packed { logic [1:0] x; logic [1:0] y; } v_pu;
  union packed signed { logic [1:0] x; logic [1:0] y; } v_psu;
  enum { E0, E1 } v_enum;
  enum int unsigned { F0, F1 } v_enum_u;
  enum logic [1:0] { G0, G1 } v_enum_l;
  enum logic signed [1:0] { H0, H1 } v_enum_ls;

  typedef int                   t_int;
  typedef int unsigned          t_uint;
  typedef logic [3:0]           t_logic;
  typedef logic signed [3:0]    t_slogic;
  typedef struct packed { logic a; } t_ps;
  typedef struct packed signed { logic a; } t_pss;
  typedef enum int unsigned { K0 } t_enum_u;
  typedef enum logic signed [1:0] { L0 } t_enum_ls;
  t_int       v_t_int;
  t_uint      v_t_uint;
  t_logic     v_t_logic;
  t_slogic    v_t_slogic;
  t_ps        v_t_ps;
  t_pss       v_t_pss;
  t_enum_u    v_t_enum_u;
  t_enum_ls   v_t_enum_ls;

  // The type of an anonymous struct or union is written again where it is used again.
  assign v_ps = '0;
  assign v_psu = '0;
  assign v_pss = v_ps;

  // A user net type is the type of two nets.
  nettype logic mynet;
  mynet n1;
  mynet n2;
endmodule
