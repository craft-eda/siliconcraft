typedef struct packed {
  logic p_valid;
  logic q_ready;
} rsp_t;

typedef struct packed {
  logic q_valid;
  logic p_ready;
} req_t;

module mux_inject (
  input  logic        idx_rsp,
  input  req_t [1:0]  slv_req_i,
  output rsp_t [1:0]  slv_rsp_o,
  output req_t        mst_req_o,
  input  rsp_t        mst_rsp_i
);
  assign mst_req_o.q_valid = slv_req_i[0].q_valid | slv_req_i[1].q_valid;
  assign mst_req_o.p_ready = slv_req_i[idx_rsp].p_ready;

  always_comb begin
    for (int i = 0; i < 2; i++) begin
      slv_rsp_o[i].p_valid = 1'b0;
      slv_rsp_o[i].q_ready = mst_rsp_i.q_ready;
    end
    slv_rsp_o[idx_rsp].p_valid = mst_rsp_i.p_valid;
  end
endmodule

module downstream (
  input  req_t req_i,
  output rsp_t rsp_o,
  input  logic p_valid_in
);
  assign rsp_o.q_ready = req_i.p_ready;
  assign rsp_o.p_valid = p_valid_in;
endmodule

module upstream (
  output req_t req_o,
  input  rsp_t rsp_i,
  input  logic q_valid_in
);
  assign req_o.q_valid = q_valid_in;
  assign req_o.p_ready = rsp_i.p_valid;
endmodule

module cycle_array_inject_inst (
  input  logic idx_rsp,
  input  logic q_valid_in,
  input  logic p_valid_in,
  output rsp_t out_rsp
);
  req_t [1:0] slv_req;
  rsp_t [1:0] slv_rsp;
  req_t       mst_req;
  rsp_t       mst_rsp;

  upstream u_up0 (
    .req_o      (slv_req[0]),
    .rsp_i      (slv_rsp[0]),
    .q_valid_in (q_valid_in)
  );
  assign slv_req[1] = '{q_valid: 1'b0, p_ready: 1'b0};

  mux_inject u_mux (
    .idx_rsp   (idx_rsp),
    .slv_req_i (slv_req),
    .slv_rsp_o (slv_rsp),
    .mst_req_o (mst_req),
    .mst_rsp_i (mst_rsp)
  );

  downstream u_down (
    .req_i      (mst_req),
    .rsp_o      (mst_rsp),
    .p_valid_in (p_valid_in)
  );

  assign out_rsp = slv_rsp[0];
endmodule
