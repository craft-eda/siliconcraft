// A library cell has no parameters, so a parameter override on an undefined module is an
// error of the worker.
module library_params (
    input  logic a,
    output logic y
);
  BUF_X1 #(.DRIVE(2)) u_buf (.A(a), .Z(y));
endmodule
