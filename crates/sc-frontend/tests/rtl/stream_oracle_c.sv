// Streams that slang folds to constants (`ref_*`, from localparams and constant functions) next
// to the same streams on inputs (`dut_*`). A test gives each input the value of its constant
// and requires both outputs to be equal, so the frontend is checked against the constant
// evaluation of the pinned slang. Widths 7, 10, 13, 16 and 24 with slice sizes that divide
// them and that do not.
module stream_oracle_c (
    input  logic [15:0] i16,
    input  logic [12:0] i13,
    input  logic [9:0]  i10,
    input  logic [23:0] i24,
    input  logic [6:0]  i7,
    input  logic [7:0]  a8,
    input  logic [3:0]  b4,
    input  logic        c1,
    input  logic [3:0]  x4,
    input  logic [4:0]  y5,
    output logic [15:0] ref_16_1, dut_16_1,
    output logic [15:0] ref_16_3, dut_16_3,
    output logic [15:0] ref_16_4, dut_16_4,
    output logic [15:0] ref_16_8, dut_16_8,
    output logic [12:0] ref_13_4, dut_13_4,
    output logic [12:0] ref_13_5, dut_13_5,
    output logic [9:0]  ref_10_3, dut_10_3,
    output logic [23:0] ref_24_8, dut_24_8,
    output logic [6:0]  ref_7_2, dut_7_2,
    output logic [12:0] ref_m4, dut_m4,
    output logic [12:0] ref_m3, dut_m3,
    output logic [3:0]  ref_n2, dut_n2,
    output logic [11:0] ref_n3, dut_n3,
    output logic [15:0] ref_u16_1, dut_u16_1,
    output logic [15:0] ref_u16_4, dut_u16_4,
    output logic [9:0]  ref_u10_4, dut_u10_4,
    output logic [12:0] ref_u13_5, dut_u13_5,
    output logic [9:0]  ref_um3, dut_um3,
    output logic [9:0]  ref_un, dut_un
);
  localparam logic [15:0] K16 = 16'hFFFE;
  localparam logic [12:0] K13 = 13'h1555;
  localparam logic [9:0]  K10 = 10'h3FE;
  localparam logic [23:0] K24 = 24'hFEDCBA;
  localparam logic [6:0]  K7 = 7'h7F;
  localparam logic [7:0]  KA8 = 8'h01;
  localparam logic [3:0]  KB4 = 4'hF;
  localparam logic        KC1 = 1'b1;
  localparam logic [3:0]  KX4 = 4'h8;
  localparam logic [4:0]  KY5 = 5'h1F;

  // Pack.
  localparam logic [15:0] R_16_1 = {<<{K16}};
  localparam logic [15:0] R_16_3 = {<<3{K16}};
  localparam logic [15:0] R_16_4 = {<<4{K16}};
  localparam logic [15:0] R_16_8 = {<<8{K16}};
  localparam logic [12:0] R_13_4 = {<<4{K13}};
  localparam logic [12:0] R_13_5 = {<<5{K13}};
  localparam logic [9:0]  R_10_3 = {<<3{K10}};
  localparam logic [23:0] R_24_8 = {<<8{K24}};
  localparam logic [6:0]  R_7_2 = {<<2{K7}};
  localparam logic [12:0] R_M4 = {<<4{KA8, KB4, KC1}};
  localparam logic [12:0] R_M3 = {<<3{KA8, KB4, KC1}};
  localparam logic [3:0]  R_N2 = {<<2{{<<{KX4}}}};
  localparam logic [11:0] R_N3 = {<<3{{<<2{K7}}, {>>{KY5}}}};
  assign ref_16_1 = R_16_1;
  assign ref_16_3 = R_16_3;
  assign ref_16_4 = R_16_4;
  assign ref_16_8 = R_16_8;
  assign ref_13_4 = R_13_4;
  assign ref_13_5 = R_13_5;
  assign ref_10_3 = R_10_3;
  assign ref_24_8 = R_24_8;
  assign ref_7_2  = R_7_2;
  assign ref_m4   = R_M4;
  assign ref_m3   = R_M3;
  assign ref_n2   = R_N2;
  assign ref_n3   = R_N3;

  assign dut_16_1 = {<<{i16}};
  assign dut_16_3 = {<<3{i16}};
  assign dut_16_4 = {<<4{i16}};
  assign dut_16_8 = {<<8{i16}};
  assign dut_13_4 = {<<4{i13}};
  assign dut_13_5 = {<<5{i13}};
  assign dut_10_3 = {<<3{i10}};
  assign dut_24_8 = {<<8{i24}};
  assign dut_7_2  = {<<2{i7}};
  assign dut_m4   = {<<4{a8, b4, c1}};
  assign dut_m3   = {<<3{a8, b4, c1}};
  assign dut_n2   = {<<2{{<<{x4}}}};
  assign dut_n3   = {<<3{{<<2{i7}}, {>>{y5}}}};

  // Unpack, in constant functions that slang evaluates.
  function automatic logic [15:0] unpack16_1(input logic [15:0] v);
    logic [15:0] t;
    {<<{t}} = v;
    return t;
  endfunction
  function automatic logic [15:0] unpack16_4(input logic [15:0] v);
    logic [15:0] t;
    {<<4{t}} = v;
    return t;
  endfunction
  function automatic logic [9:0] unpack10_4(input logic [9:0] v);
    logic [9:0] t;
    {<<4{t}} = v;
    return t;
  endfunction
  function automatic logic [12:0] unpack13_5(input logic [12:0] v);
    logic [12:0] t;
    {<<5{t}} = v;
    return t;
  endfunction
  function automatic logic [9:0] unpack_two3(input logic [9:0] v);
    logic [3:0] m;
    logic [5:0] n;
    {<<3{m, n}} = v;
    return {m, n};
  endfunction
  function automatic logic [9:0] unpack_nested(input logic [9:0] v);
    logic [1:0] p;
    logic [3:0] q;
    logic [3:0] r;
    {<<4{{<<{p}}, q, r}} = v;
    return {p, q, r};
  endfunction

  localparam logic [15:0] R_U16_1 = unpack16_1(K16);
  localparam logic [15:0] R_U16_4 = unpack16_4(K16);
  localparam logic [9:0]  R_U10_4 = unpack10_4(K10);
  localparam logic [12:0] R_U13_5 = unpack13_5(K13);
  localparam logic [9:0]  R_UM3 = unpack_two3(K10);
  localparam logic [9:0]  R_UN = unpack_nested(K10);
  assign ref_u16_1 = R_U16_1;
  assign ref_u16_4 = R_U16_4;
  assign ref_u10_4 = R_U10_4;
  assign ref_u13_5 = R_U13_5;
  assign ref_um3   = R_UM3;
  assign ref_un    = R_UN;

  logic [15:0] t16_1;
  logic [15:0] t16_4;
  logic [9:0]  t10_4;
  logic [12:0] t13_5;
  logic [3:0]  um;
  logic [5:0]  un;
  logic [1:0]  np;
  logic [3:0]  nq;
  logic [3:0]  nr;
  assign {<<{t16_1}} = i16;
  assign {<<4{t16_4}} = i16;
  assign {<<4{t10_4}} = i10;
  assign {<<5{t13_5}} = i13;
  assign {<<3{um, un}} = i10;
  assign {<<4{{<<{np}}, nq, nr}} = i10;
  assign dut_u16_1 = t16_1;
  assign dut_u16_4 = t16_4;
  assign dut_u10_4 = t10_4;
  assign dut_u13_5 = t13_5;
  assign dut_um3 = {um, un};
  assign dut_un = {np, nq, nr};
endmodule
