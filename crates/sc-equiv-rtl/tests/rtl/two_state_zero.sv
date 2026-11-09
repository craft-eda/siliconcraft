// Places where a two-state value is 0 with no x source (Table 6-7, 11.5.1): they keep 0 under the
// don't care rule. Every output is defined and 0 for the inputs the tests give.
typedef struct { bit [3:0] a; } zs_t;

module two_state_zero (
  input  logic clk,
  input  logic l_in,
  input  bit   en,
  input  bit [1:0] k,
  output bit   b_top,
  output bit [3:0] z_fresh, z_func, z_undr, z_init, z_arr, z_elem, z_reg, z_const,
  output bit   z_part
);
  // A conversion of a top input.
  assign b_top = l_in;

  // A function result and an output argument that a path leaves unset read their default.
  function automatic bit [3:0] f_res(input bit c);
    if (c) f_res = 4'd5;
  endfunction
  assign z_fresh = f_res(en);

  task automatic t_out(input bit c, output bit [3:0] o);
    if (c) o = 4'd5;
  endtask
  always_comb t_out(en, z_func);

  // A two-state variable that nothing drives, and a struct member that nothing drives.
  bit [3:0] u;
  assign z_undr = u;
  zs_t sv;
  assign z_init = sv.a;

  // A defined index outside a three-row table.
  bit [3:0] mem [3];
  assign mem[0] = 4'd1;
  assign mem[1] = 4'd2;
  assign mem[2] = 4'd3;
  assign z_arr = mem[k];

  // Constant selects outside the value or with x bits.
  bit [3:0] vv;
  assign vv = {en, en, en, en};
  localparam int OUT = 6;
  assign z_elem = {3'b0, vv[OUT]};
  assign z_part = vv[1'bx];

  // A two-state register before its first store.
  bit [3:0] r;
  always_ff @(posedge clk) r <= r + 4'd1;
  assign z_reg = r;

  // An x constant converted by slang.
  assign z_const = 4'bx01x;
endmodule
