// Cells that cannot change a logic value, placed by the RTL: a macro with inputs only (a monitor),
// whose pins the netlist check compares, and two cells without a signal pin, which it leaves out.
module net_inert (
  input logic a,
  input logic b,
  output logic y
);
  logic s;
  assign s = a ^ b;
  assign y = a & b;
  MON u_mon (.A(a), .S(s));
  DEC u_dec ();
  TAP u_tap ();
endmodule
