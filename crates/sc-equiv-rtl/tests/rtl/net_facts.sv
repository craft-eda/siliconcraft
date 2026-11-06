// A state register of an enum type with three values in two bits. The netlist reads the
// output from the high state bit, which equals `s_q == S2` only on the values of the type, so
// the step case needs the enum fact that the state is not 3.
module net_facts (input logic clk_i, input logic rst_ni, output logic y_o);
  typedef enum logic [1:0] {S0, S1, S2} st_e;
  st_e  s_q;
  logic y_q;
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) begin
      s_q <= S0;
      y_q <= 1'b0;
    end else begin
      case (s_q)
        S0:      s_q <= S1;
        S1:      s_q <= S2;
        default: s_q <= S0;
      endcase
      y_q <= (s_q == S2);
    end
  end
  assign y_o = y_q;
endmodule
