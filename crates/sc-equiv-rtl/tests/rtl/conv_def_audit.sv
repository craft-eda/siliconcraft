// A two-state variable written on a unique no-match path is not defined, so a four-state copy of
// it is not either and a bit count of that copy is refused (`EQV0120`).
module conv_def_audit (input bit [1:0] s, output bit [3:0] y);
  bit [3:0] w;
  logic [3:0] lw;
  always_comb begin
    unique case (s)
      2'b00: w = 4'd1;
      2'b01: w = 4'd2;
    endcase
  end
  assign lw = w;
  assign y = 4'($countones(lw));
endmodule
