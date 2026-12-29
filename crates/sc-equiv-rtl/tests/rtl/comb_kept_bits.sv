// A choice that reads a bit of the variable it assigns, where every arm leaves that bit alone: the bit
// has one value in all arms (IEEE 1800-2023 12.4, 12.5), so it does not depend on the choice.
module comb_kept_bits (
    input  logic [2:0] in,
    input  logic       sel,
    output logic [2:0] resp,
    output logic [2:0] kind,
    output logic       pop
);
  logic go;

  always_comb begin
    resp = in;
    go   = 1'b0;
    if (pop) go = 1'b1;
    if (go || sel) resp[0] = 1'b0;
  end
  assign pop = resp[1];

  logic [1:0] top;
  always_comb begin
    kind = in;
    case ({top[0], sel})
      2'b00: kind[0] = 1'b1;
      2'b01: begin
        if (top[1]) kind[0] = 1'b0;
      end
      2'b10: kind[0] = ~in[0];
      default: ;
    endcase
  end
  assign top = kind[2:1];
endmodule
