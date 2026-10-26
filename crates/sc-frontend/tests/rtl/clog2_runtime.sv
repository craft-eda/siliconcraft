// $clog2 of a signal is a runtime call, not a constant: the call has its record.
module clog2_runtime (
    input  logic [7:0] a,
    output logic [31:0] y
);
  assign y = $clog2(a);
endmodule
