// Modules with type parameters, for the `black_boxes` of `equiv.netlist`: an entry gives the type of
// each type parameter (IEEE 1800-2023 6.20.3) as slang prints it.
package net_bbtype_pkg;
  typedef struct packed {
    logic [2:0] a;
    logic b;
  } cfg_t;
  typedef cfg_t alias_t;
  typedef enum logic [1:0] {
    A,
    B
  } e_t;
endpackage

module net_bbtype_ram #(
  parameter int unsigned N = 32'd4,
  parameter type cfg_t = logic,
  parameter type data_t = logic [N-1:0]
) (
  input  cfg_t  cfg,
  input  data_t d,
  output data_t q
);
endmodule

// The type parameter of the memory is the type parameter of this module.
module net_bbtype_pass #(
  parameter type own_t = logic [1:0]
) (
  input  own_t       cfg,
  input  logic [3:0] d,
  output logic [3:0] q
);
  net_bbtype_ram #(.cfg_t(own_t)) u (.cfg(cfg), .d(d), .q(q));
endmodule

module net_bbtype (
  input  logic [3:0] d_i,
  output logic [3:0] q_o [0:10]
);
  typedef logic [3:0] own_t;
  typedef struct packed {
    logic [1:0] hi;
    logic [1:0] lo;
  } pair_t;
  net_bbtype_ram plain (.cfg(d_i[0]), .d(d_i), .q(q_o[0]));
  net_bbtype_ram #(.cfg_t(net_bbtype_pkg::cfg_t)) pkg (.cfg(d_i), .d(d_i), .q(q_o[1]));
  net_bbtype_ram #(.cfg_t(pair_t)) local_struct (.cfg(d_i), .d(d_i), .q(q_o[2]));
  net_bbtype_ram #(.cfg_t(own_t)) local_alias (.cfg(d_i), .d(d_i), .q(q_o[3]));
  net_bbtype_ram #(.cfg_t(logic signed [0:3])) up (.cfg(d_i), .d(d_i), .q(q_o[4]));
  net_bbtype_ram #(.cfg_t(bit [0:0][3:0])) two (.cfg(d_i), .d(d_i), .q(q_o[5]));
  net_bbtype_ram #(.cfg_t(net_bbtype_pkg::alias_t)) twice (.cfg(d_i), .d(d_i), .q(q_o[6]));
  net_bbtype_ram #(.cfg_t(net_bbtype_pkg::cfg_t [0:0])) of_struct (.cfg(d_i), .d(d_i), .q(q_o[7]));
  net_bbtype_ram #(.cfg_t(byte unsigned)) builtin (.cfg({d_i, d_i}), .d(d_i), .q(q_o[8]));
  net_bbtype_ram #(.cfg_t(net_bbtype_pkg::e_t)) enumerated (
    .cfg(net_bbtype_pkg::e_t'(d_i[1:0])),
    .d(d_i),
    .q(q_o[9])
  );
  net_bbtype_pass #(.own_t(logic [2:0])) pass (.cfg(d_i[2:0]), .d(d_i), .q(q_o[10]));
endmodule
