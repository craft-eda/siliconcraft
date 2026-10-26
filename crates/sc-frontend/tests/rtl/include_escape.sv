// An include that leaves the bundle is refused, whatever the include directories hold.
module include_escape (
    input  logic a,
    output logic y
);
`include "../outside.svh"
  assign y = a;
endmodule
