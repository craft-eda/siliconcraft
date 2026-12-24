// `do ... while` and `while` loops whose condition reads a signal (IEEE 1800-2023 12.7.4, 12.7.5).
module loop_rt_while (
  input  logic [2:0] h,
  input  logic [7:0] a,
  output logic [7:0] y_do,
  output logic [7:0] y_while
);
  // The body of a `do` runs once before the test.
  always_comb begin
    int i;
    y_do = '0;
    i = 0;
    do begin
      y_do[i] = ~a[i];
      i++;
    end while (i < h);
  end

  // The variable of a `while` is written in the body.
  always_comb begin
    logic [3:0] i;
    y_while = a;
    i = 4'd1;
    while (i < {1'b0, h}) begin
      y_while[i] = y_while[i] ^ y_while[i-1];
      i += 4'd2;
    end
  end
endmodule
