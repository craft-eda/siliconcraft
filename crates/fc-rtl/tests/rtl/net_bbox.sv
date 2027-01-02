// The gold of the netlist run tests: a library cell without a function (a black box whose
// output both sides share) feeds `y`; `z` is plain logic.
module net_bbox (input logic a, input logic b, output logic y, output logic z);
  BBOX u (.A(a), .Y(y));
  assign z = ~b;
endmodule
