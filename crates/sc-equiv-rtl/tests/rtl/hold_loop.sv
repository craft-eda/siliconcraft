// A loop across a module boundary: the parent register feeds `u_c`, whose output is the next
// value of the register. It stays at its reset value 0.
module hold_loop_child (
    input  logic i,
    input  logic b,
    output logic o
);
  assign o = i & b;
endmodule

module hold_loop (
    input  logic clk_i,
    input  logic rst_ni,
    input  logic a_i,
    input  logic b_i,
    output logic y_o
);
  logic q, d;
  hold_loop_child u_c (
      .i(q),
      .b(b_i),
      .o(d)
  );
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) q <= 1'b0;
    else q <= d;
  end
  assign y_o = q | a_i;
endmodule
