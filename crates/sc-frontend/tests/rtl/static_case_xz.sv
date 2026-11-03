// The decoder with a four-state selector and no `default`: the items cover every two-state
// value and the lowering carries no x or z, so the static result is written on every path
// (IEEE 1800-2023 12.5, 13.3.2) and the function lowers.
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
