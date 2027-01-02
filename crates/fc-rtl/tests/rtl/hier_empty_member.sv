// An empty member (a lone `;` in a module body or a generate block, IEEE 1800-2023 A.1.4
// `non_port_module_item` through `module_or_generate_item`): it carries no hardware.
module hier_empty_member (
  input  logic [1:0] a,
  output logic [1:0] y
);
  ;
  assign y[0] = ~a[0];
  if (1) begin : g
    ;
    assign y[1] = a[1];
  end
endmodule
