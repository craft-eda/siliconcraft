// A wrong value where one item matches alone (s = 0 reads a in gold, s = 3 reads 5).
module dc_unique (
  input  bit [1:0] s,
  input  bit [3:0] a, b,
  output bit [3:0] y_over, y_none
);
  always_comb begin
    y_over = 4'd9;
    casez (s)
      2'b00: y_over = b;
      2'b?1: y_over = b;
      default: y_over = 4'd5;
    endcase
  end
  always_comb begin
    y_none = 4'd0;
    case (s)
      2'b00: y_none = a;
      2'b01: y_none = a;
      default: y_none = 4'd0;
    endcase
  end
endmodule
