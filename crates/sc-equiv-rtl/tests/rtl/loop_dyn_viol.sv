// A unique case without a match writes the flags of the loop as x, each on its own: a path
// may have stopped without a break, so a later break of the path that runs does not end the
// loop.
module loop_dyn_viol (input logic [1:0] s, output logic y);
  always_comb begin
    y = 1'b0;
    for (int i = 0; i < 2; i++) begin
      if (i == 1) y = 1'b1;
      unique case (s)
        2'd0: break;
      endcase
      if (i == 0) break;
    end
  end
endmodule
