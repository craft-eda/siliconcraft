// A loop that writes the elements of a wide variable one after the other, each from the one
// before it: a cycle of words that is no cycle of bits.
module loop_wide (
    input  logic [255:0]      en,
    input  logic [7:0]        d,
    output logic [255:0][7:0] y
);
  logic [255:0][7:0] sum;
  always_comb begin
    y = '0;
    for (int i = 0; i < 256; i++) if (en[i]) y[i] = sum[i] ^ d;
  end
  assign sum = {y[254:0], ~d};
endmodule
