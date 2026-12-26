// A loop that writes the elements of a wide variable one after the other, each from the one
// before it: a cycle of words that is no cycle of bits. With 2048 writes to 16384 bits the body is
// above the size from which its wiring is made small.
module loop_wide (
    input  logic [2047:0]      en,
    input  logic [7:0]        d,
    output logic [2047:0][7:0] y
);
  logic [2047:0][7:0] sum;
  always_comb begin
    y = '0;
    for (int i = 0; i < 2048; i++) if (en[i]) y[i] = sum[i] ^ d;
  end
  assign sum = {y[2046:0], ~d};
endmodule
