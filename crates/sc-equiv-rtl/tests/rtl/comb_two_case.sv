module comb_two_case (output bit [3:0] y);
  logic [1:0] s;
  assign s = 2'bx1;
  always_comb begin
    case (s)
      2'b00: y = 4'd1;
      default: y = 4'd2;
    endcase
  end
endmodule
