// The same decoder with a four-state selector and no `default`: an x or z selector matches no
// item, which leaves the static result unwritten (IEEE 1800-2023 12.5, 13.3.2): RTL0258.
module static_case_xz (
    input  logic [1:0] s,
    output logic [3:0] y
);
  function logic [3:0] dec(input logic [1:0] k);
    case (k)
      2'd0: dec = 4'b0001;
      2'd1: dec = 4'b0010;
      2'd2: dec = 4'b0100;
      2'd3: dec = 4'b1000;
    endcase
  endfunction

  assign y = dec(s);
endmodule
