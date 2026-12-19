// Proof wrapper of ibex_prefetch_buffer with a model of the instruction bus protocol. The
// environment register `env_q` counts the requests that are granted and not yet answered; a
// response (`instr_rvalid_i`) reaches the buffer only while the count is not 0, and a grant
// only counts while the buffer requests. The properties `ok_o`:
//   0: at most the two requests of the buffer are outstanding (the outstanding bits are a
//      thermometer code);
//   1: a request marked for discard is outstanding;
//   2: the fetch FIFO valid bits are a thermometer code;
//   3: the buffer never pushes a response into a full FIFO (the assertion
//      IbexFetchFifoPushFull of ibex_fetch_fifo, which the prefetch buffer must keep);
//   4: the environment count equals the number of outstanding requests of the buffer.
module prefetch_inv_top (
  input  logic        clk_i,
  input  logic        rst_ni,
  input  logic        req_i,
  input  logic        branch_i,
  input  logic [31:0] addr_i,
  input  logic        ready_i,
  input  logic        cheriot_force_uc_i,
  input  logic        instr_gnt_i,
  input  logic [31:0] instr_rdata_i,
  input  logic        instr_err_i,
  input  logic        instr_rvalid_i,
  output logic [4:0]  ok_o
);
  logic        valid, err, err_plus2, instr_req, busy;
  logic [31:0] rdata, addr, instr_addr;
  logic [1:0]  outstanding, discard;
  logic [2:0]  fifo_valid;
  logic [1:0]  env_q, env_d;
  logic        rvalid, grant;

  assign rvalid = instr_rvalid_i & (env_q != 2'd0);

  ibex_prefetch_buffer #(.ResetAll(1'b0)) buf_i (
    .clk_i, .rst_ni, .req_i, .branch_i, .addr_i, .ready_i,
    .valid_o(valid), .rdata_o(rdata), .addr_o(addr), .err_o(err), .err_plus2_o(err_plus2),
    .cheriot_force_uc_i,
    .instr_req_o(instr_req), .instr_gnt_i, .instr_addr_o(instr_addr),
    .instr_rdata_i, .instr_err_i, .instr_rvalid_i(rvalid), .busy_o(busy),
    .probe_outstanding_o(outstanding), .probe_discard_o(discard), .probe_fifo_valid_o(fifo_valid)
  );

  assign grant = instr_req & instr_gnt_i;
  assign env_d = env_q + {1'b0, grant} - {1'b0, rvalid};

  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) env_q <= 2'd0;
    else         env_q <= env_d;
  end

  assign ok_o[0] = ~outstanding[1] | outstanding[0];
  assign ok_o[1] = (~discard[0] | outstanding[0]) & (~discard[1] | outstanding[1]);
  assign ok_o[2] = (~fifo_valid[1] | fifo_valid[0]) & (~fifo_valid[2] | fifo_valid[1]);
  assign ok_o[3] = ~(rvalid & ~discard[0] & fifo_valid[2] & ~branch_i);
  assign ok_o[4] = env_q == ({1'b0, outstanding[0]} + {1'b0, outstanding[1]});
endmodule
