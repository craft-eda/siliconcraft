// An increment, a decrement and a compound assignment as statements are supported.
module increment_stmt (
    input  logic [3:0] a,
    output logic [3:0] y
);
  always_comb begin
    automatic logic [3:0] x = a;
    x++;
    --x;
    x += 4'd2;
    y = x;
  end
endmodule
