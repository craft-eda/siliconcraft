// The same functions of streaming concatenations evaluated by the compiler on a constant (`K_*`)
// and mapped as logic (`y_*`).
module stream_const (
    input logic [15:0] a,
    output logic [15:0] k_pack,
    output logic [15:0] y_pack,
    output logic [15:0] k_wide,
    output logic [15:0] y_wide,
    output logic [15:0] k_unpack,
    output logic [15:0] y_unpack,
    output logic [15:0] k_more,
    output logic [15:0] y_more,
    output logic [15:0] k_struct,
    output logic [15:0] y_struct,
    output logic [15:0] k_to_struct,
    output logic [15:0] y_to_struct,
    output logic [15:0] k_un_struct,
    output logic [15:0] y_un_struct,
    output logic [15:0] k_nest,
    output logic [15:0] y_nest
);
  typedef struct {
    logic [2:0] x;
    logic [4:0] y;
    logic [3:0] z[0:1];
  } st_t;
  function automatic logic [15:0] pack(input logic [15:0] v);
    pack = {<<5{v}};
  endfunction
  function automatic logic [15:0] wide(input logic [15:0] v);
    wide = {<<3{v[12:2]}};
  endfunction
  function automatic logic [15:0] unpack(input logic [15:0] v);
    logic [4:0] p;
    logic [10:0] q;
    {<<4{p, q}} = v;
    unpack = {p, q};
  endfunction
  function automatic logic [15:0] more(input logic [15:0] v);
    logic [7:0] p;
    {<<4{p}} = v;
    more = {8'h00, p};
  endfunction
  function automatic logic [15:0] of_struct(input logic [15:0] v);
    st_t s;
    s.x = v[2:0];
    s.y = v[7:3];
    s.z[0] = v[11:8];
    s.z[1] = v[15:12];
    of_struct = {<<3{s}};
  endfunction
  function automatic logic [15:0] to_struct(input logic [15:0] v);
    st_t s;
    s = {<<7{v}};
    to_struct = {s.z[1], s.z[0], s.y, s.x};
  endfunction
  function automatic logic [15:0] un_struct(input logic [15:0] v);
    st_t s;
    {<<2{s}} = v;
    un_struct = {s.z[1], s.z[0], s.y, s.x};
  endfunction
  function automatic logic [15:0] nest(input logic [15:0] v);
    nest = {<<5{v[3:0], {<<2{v[15:7]}}, v[6:4]}};
  endfunction
  localparam logic [15:0] A = 16'b1x01_0011_10x1_0110;
  localparam logic [15:0] K_pack = pack(A);
  localparam logic [15:0] K_wide = wide(A);
  localparam logic [15:0] K_unpack = unpack(A);
  localparam logic [15:0] K_more = more(A);
  localparam logic [15:0] K_struct = of_struct(A);
  localparam logic [15:0] K_to_struct = to_struct(A);
  localparam logic [15:0] K_un_struct = un_struct(A);
  localparam logic [15:0] K_nest = nest(A);
  assign k_pack = K_pack;
  assign y_pack = pack(a);
  assign k_wide = K_wide;
  assign y_wide = wide(a);
  assign k_unpack = K_unpack;
  assign y_unpack = unpack(a);
  assign k_more = K_more;
  assign y_more = more(a);
  assign k_struct = K_struct;
  assign y_struct = of_struct(a);
  assign k_to_struct = K_to_struct;
  assign y_to_struct = to_struct(a);
  assign k_un_struct = K_un_struct;
  assign y_un_struct = un_struct(a);
  assign k_nest = K_nest;
  assign y_nest = nest(a);
endmodule
