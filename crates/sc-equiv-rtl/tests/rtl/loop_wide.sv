// A loop that writes the elements of a wide variable one after the other, each from the one
// before it: a cycle of words that is no cycle of bits. There are 2048 writes to 16384 bits, so a copy of the
// variable for each write is 100 times the bits that the writes make.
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
