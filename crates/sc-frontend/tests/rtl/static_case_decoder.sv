// A static function whose `case` items cover every value of a two-state selector: no path
// matches none, so the result is written on every path and the call lowers (IEEE 1800-2023
// 12.5).
module static_case_decoder (
    input  bit   [1:0] s,
    output logic [3:0] y
);
  function logic [3:0] dec(input bit [1:0] k);
    case (k)
      2'd0: dec = 4'b0001;
      2'd1: dec = 4'b0010;
      2'd2: dec = 4'b0100;
      2'd3: dec = 4'b1000;
    endcase
  endfunction

  assign y = dec(s);
endmodule
