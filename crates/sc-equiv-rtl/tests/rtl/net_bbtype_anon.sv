// A type parameter whose type has no name: the `black_boxes` of `equiv.netlist` can only ignore it.
module net_bbtype_anon_ram #(
  parameter type cfg_t = struct packed {
    logic a;
    logic b;
  }
) (
  input  cfg_t cfg,
  output logic q
);
endmodule

module net_bbtype_anon (
  input  logic [1:0] d_i,
  output logic       q_o
);
  net_bbtype_anon_ram u (
    .cfg(d_i),
    .q(q_o)
  );
endmodule
