// A define that spells an include with `../`: the file is in the request, so it is found.
`define HDR "../inc/include_define.a.svh"
`include `HDR
module include_define (
    input  logic [`DEF_WIDTH-1:0] a,
    output logic [`DEF_WIDTH-1:0] y
);
  assign y = a;
endmodule
