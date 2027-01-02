// Streaming concatenations in procedural code: blocking, nonblocking, in a loop, in a function,
// with an index that is a loop variable.
module stream_proc (
    input logic clk,
    input logic [7:0] a,
    input logic [3:0] b,
    input logic c,
    output logic [7:0] y,
    output logic [3:0] z,
    output logic [7:0] y_fn,
    output logic [15:0] y_loop,
    output logic [7:0] y_idx,
    output logic [7:0] q,
    output logic [3:0] r
);
  function automatic logic [7:0] rev(input logic [7:0] x);
    rev = {<<{x}};
  endfunction
  always_comb begin
    y = {<<3{a}};
    if (c) {<<3{y, z}} = {a, b};
    else begin
      z = b;
      {>>{y}} = {<<4{y}};
    end
  end
  always_comb y_fn = rev(a);
  always_comb begin
    for (int i = 0; i < 2; i++) begin
      y_loop[8*i+:8] = {<<2{a}};
    end
    for (int i = 0; i < 2; i++) {<<{y_idx[4*i+:4]}} = a[4*i+:4];
  end
  always_ff @(posedge clk) {<<3{q, r}} <= {a, b};
endmodule
