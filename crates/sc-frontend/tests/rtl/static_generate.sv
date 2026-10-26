// A block variable of an always_ff in a loop generate is static: one register for each
// iteration, named by the iteration.
module static_generate (
    input  logic       clk,
    output logic [7:0] q
);
  for (genvar i = 0; i < 2; i++) begin : g
    logic [3:0] o;
    always_ff @(posedge clk) begin : cnt
      logic [3:0] c;
      c = c + 4'd1;
      o <= c;
    end
    assign q[i*4+:4] = o;
  end
endmodule
