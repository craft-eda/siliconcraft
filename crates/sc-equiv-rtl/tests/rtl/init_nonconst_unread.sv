// A variable whose initial value reads signals and that nothing reads is dropped (IEEE 1800-2023
// 6.8: the value is taken once at time zero).
module init_nonconst_unread (input logic [3:0] a, output logic [3:0] y);
  logic unused = &a;
  assign y = ~a;
endmodule
