// Two stages of a packed array of enum registers with five values in three bits. The select of
// a constant table by the second element is x on the values 5 to 7, which the elements never
// hold from reset: the step case of the x claims needs the enum facts of the elements.
module net_facts_arr (input logic clk_i, input logic rst_ni, output logic y_o);
  typedef enum logic [2:0] {F0, F1, F2, F3, F4} fmt_e;
  localparam logic [4:0] TAB = 5'b10110;
  fmt_e [1:0] p_q;
  logic y_q;
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) begin
      p_q[0] <= F0;
      p_q[1] <= F0;
      y_q <= 1'b0;
    end else begin
      p_q[0] <= (p_q[0] == F4) ? F0 : fmt_e'(p_q[0] + 3'd1);
      p_q[1] <= p_q[0];
      y_q <= TAB[p_q[1]];
    end
  end
  assign y_o = y_q;
endmodule
