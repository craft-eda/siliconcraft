// Every arm of a case on a signal breaks: every path leaves the loop in the first iteration,
// also in a loop without a bound of its own.
module loop_dyn_allbreak (input logic [1:0] s, output logic [1:0] y);
  always_comb begin
    y = 2'b00;
    while (1) begin
      case (s)
        2'd0: begin
          y = 2'b01;
          break;
        end
        default: begin
          y = 2'b10;
          break;
        end
      endcase
    end
  end
endmodule
