// A slice of an unpacked array written against its declared direction: the error of
// `reversed_select_assign`.
module reversed_select_unpacked (
    input  logic [7:0] a[0:3],
    output logic [7:0] y[0:1]
);
  assign y = a[2:1];
endmodule
