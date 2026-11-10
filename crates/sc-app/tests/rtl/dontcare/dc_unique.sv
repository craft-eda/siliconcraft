// A unique construct with an overlap or no match assigns x; into a two-state variable it is a
// don't care. Where one item matches alone the value is defined.
module dc_unique (
  input  bit [1:0] s,
  input  bit [3:0] a, b,
  output bit [3:0] y_over, y_none
);
  // overlap on s = 2'b01
  always_comb begin
    y_over = 4'd9;
    unique casez (s)
      2'b0?: y_over = a;
      2'b?1: y_over = b;
      default: y_over = 4'd5;
    endcase
  end
  // no match for s = 2 or 3
  always_comb begin
    unique case (s)
      2'b00: y_none = a;
      2'b01: y_none = b;
    endcase
  end
endmodule
