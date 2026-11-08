// Automatic block locals with an initial value that is not a constant (IEEE 1800-2023 6.21): the
// initial value is assigned each time the block is entered, in a case item and in a loop body.
module comb_auto_init (
    input  logic [1:0] s,
    input  logic [3:0] a,
    output logic [3:0] y,
    output logic [3:0] z
);
  always_comb begin
    y = '0;
    case (s)
      2'd1: begin
        automatic logic [3:0] index = a - 4'd2;
        if (index[0]) y = 4'hf;
        else begin
          index = (index >> 1) << 1;
          y = index;
        end
      end
      default: y = a;
    endcase
  end
  always_comb begin
    z = '0;
    for (int i = 0; i < 3; i++) begin
      automatic logic [3:0] t = a + 4'(i);
      t = t + 4'd1;
      z = z + t;
    end
  end
endmodule
