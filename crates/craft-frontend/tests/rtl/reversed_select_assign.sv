// A part select of a packed vector written against its declared direction: slang rejects it,
// so the exchange holds an error and nothing is lowered.
module reversed_select_assign (
    input  logic [3:0] x,
    output logic [3:0] y
);
  assign y = x[0:3];
endmodule
