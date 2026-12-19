// Monitor of ibex_prefetch_buffer (unmodified Ibex): each input port is bound by its name to
// state of the design (`reg:<path>`: the register as the Word IR names it, `in:<port>`: a
// port of the top in the current step), see AGENTS.md of sc-word-inv. An escaped identifier
// gives a port name with `.` and `[`. Outputs `assume_*` are assumptions, the others properties.
//
// The assumption is the bus rule: a response (instr_rvalid_i) comes only for an outstanding
// request. The properties:
//   outstanding_is_thermometer:  at most the two requests of the buffer are outstanding, oldest
//                                first;
//   discard_implies_outstanding: a request marked for discard is outstanding;
//   fifo_is_thermometer:         the fetch FIFO valid bits are a thermometer code;
//   no_push_into_full_fifo:      the buffer never pushes a response into a full FIFO (the
//                                assertion IbexFetchFifoPushFull of ibex_fetch_fifo, which the
//                                prefetch buffer must keep).
module prefetch_mon (
  input  logic [2:0] \reg:fifo_i.valid_q[2:0] ,
  input  logic [1:0] \reg:rdata_outstanding_q[1:0] ,
  input  logic [1:0] \reg:branch_discard_q[1:0] ,
  input  logic       \in:instr_rvalid_i ,
  input  logic       \in:branch_i ,
  output logic       assume_rvalid_only_if_outstanding,
  output logic       outstanding_is_thermometer,
  output logic       discard_implies_outstanding,
  output logic       fifo_is_thermometer,
  output logic       no_push_into_full_fifo
);
  logic [2:0] fv;
  logic [1:0] o, d;
  assign fv = \reg:fifo_i.valid_q[2:0] ;
  assign o  = \reg:rdata_outstanding_q[1:0] ;
  assign d  = \reg:branch_discard_q[1:0] ;
  assign assume_rvalid_only_if_outstanding = ~\in:instr_rvalid_i | (|o);
  assign outstanding_is_thermometer = ~o[1] | o[0];
  assign discard_implies_outstanding = (~d[0] | o[0]) & (~d[1] | o[1]);
  assign fifo_is_thermometer = (~fv[1] | fv[0]) & (~fv[2] | fv[1]);
  assign no_push_into_full_fifo = ~(\in:instr_rvalid_i & ~d[0] & fv[2] & ~\in:branch_i );
endmodule
