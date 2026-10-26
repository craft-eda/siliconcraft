// Two forms that the exchange of version 1 cannot carry: a value range as an item of
// case inside, and a slice of an unpacked array. Each is a construct record of its own.
module unsupported_range (
    input  logic [3:0] a,
    output logic       hit,
    output logic [7:0] pair
);
  logic [7:0] mem [0:3];
  assign mem[0] = 8'd1;
  assign mem[1] = 8'd2;
  assign mem[2] = 8'd3;
  assign mem[3] = 8'd4;

  always_comb begin
    case (a) inside
      [4'd2 : 4'd5]: hit = 1'b1;
      default: hit = 1'b0;
    endcase
  end

  logic [7:0] two [0:1];
  assign two = mem[1:2];
  assign pair = two[0] ^ two[1];
endmodule
