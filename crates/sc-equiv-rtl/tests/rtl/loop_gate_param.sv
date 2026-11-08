// A parameter that gates a path through a logical operator closes a cycle of words but no cycle
// of bits: `0 && q` is 0 and `1 || s` is 1 whatever the other operand is (IEEE 1800-2023
// 11.4.7), so `p` and `r` read nothing and the two feedbacks are no loops.
module loop_gate_param (input logic a, input logic b, output logic p, output logic q,
                        output logic r, output logic s);
  localparam bit OFF = 1'b0;
  localparam bit ON = 1'b1;
  assign q = a & ~p;
  assign p = OFF && q;
  assign s = b | r;
  assign r = ON || s;
endmodule
