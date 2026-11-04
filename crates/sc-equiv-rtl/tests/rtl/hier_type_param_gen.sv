// A type parameter that a body only passes on, through a generate block and a generate loop:
// the body declares nothing of that type itself, as the CVA6 `id_stage` passes
// `branchpredict_sbe_t` to its decoders. The leaf port types name the alias of the parameter of
// the enclosing body.
module hier_tparam_gen_leaf #(
    parameter type t = logic
) (
    input  t d_i,
    output t q_o
);
  assign q_o = d_i;
endmodule

module hier_tparam_gen_mid #(
    parameter bit En = 1'b1,
    parameter type t = logic
) (
    input  logic [3:0] d_i,
    output logic [3:0] q_o
);
  logic [3:0] q0;
  logic [3:0] q1 [2];
  if (En) begin : g_en
    hier_tparam_gen_leaf #(.t(t)) u_leaf (.d_i(d_i), .q_o(q0));
  end else begin : g_no
    assign q0 = d_i;
  end
  for (genvar i = 0; i < 2; i++) begin : g_loop
    hier_tparam_gen_leaf #(.t(t)) u_leaf (.d_i(d_i), .q_o(q1[i]));
  end
  assign q_o = q0 & q1[0] & q1[1];
endmodule

module hier_type_param_gen (
    input  logic [3:0] d_i,
    output logic [3:0] q_o
);
  hier_tparam_gen_mid #(.t(logic [3:0])) u_mid (.d_i(d_i), .q_o(q_o));
endmodule
