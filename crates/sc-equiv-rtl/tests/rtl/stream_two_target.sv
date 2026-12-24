// A constant with x bits assigned to a streaming target: the x bits are 0 in a two-state variable
// and stay in a four-state one (IEEE 1800-2023 6.11.2). The x bits of a signal stay in both.
module stream_two_target (
    input logic [7:0] a,
    output bit [7:0] y_cont,
    output bit [7:0] y_proc,
    output bit [3:0] y_two,
    output logic [3:0] y_four,
    output bit [7:0] y_src,
    output bit [7:0] y_sig,
    output bit [3:0] y_cat,
    output bit [3:0] y_op,
    output bit [3:0] y_repl,
    output bit [3:0] y_par,
    output bit [3:0] y_lcat,
    output logic [3:0] y_lfour,
    output bit [7:0] y_pack
);
  assign {<<{y_cont}} = 8'bx01x_0101;
  always_comb {>>{y_proc}} = 8'bx01x_0101;
  assign {>>{y_two, y_four}} = 8'bx01x_x10x;
  assign {<<4{y_src}} = {>>{8'bx01x_0101}};
  assign {<<4{y_sig}} = a;
  localparam logic [7:0] P = 8'bx1x0_x01x;
  assign {>>{y_cat}} = {2'bx0, 2'b1x};
  assign {>>{y_op}} = 4'bx01x | 4'b0;
  assign {>>{y_repl}} = {2{2'bx1}};
  assign {>>{y_par}} = P[3:0];
  assign {>>{{y_lcat, y_lfour}}} = 8'bx01x_x01x;
  assign y_pack = {>>{4'bx01x, {4'bx01x}}};
endmodule
