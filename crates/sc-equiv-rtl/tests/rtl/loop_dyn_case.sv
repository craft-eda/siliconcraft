// A break and a continue in the arms of a case on a selector that is not a constant.
module loop_dyn_case (input logic [7:0] s, output logic [3:0] y);
  always_comb begin
    y = '0;
    for (int i = 0; i < 4; i++) begin
      case (s[2*i+:2])
        2'd0: continue;
        2'd1: break;
        default: ;
      endcase
      y[i] = 1'b1;
    end
  end
endmodule
