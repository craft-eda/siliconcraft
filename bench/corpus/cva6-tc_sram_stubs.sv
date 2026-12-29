// Copyright (c) 2026 ETH Zurich and University of Bologna.
// SPDX-License-Identifier: SHL-0.51

// Synthesis-only SRAM declarations matching tech_cells_generic. The public
// wrapper preserves parameters as metadata and instantiates a blackbox leaf.
//
// SiliconCraft corpus copy of `cva6/support/tc_sram_stubs.sv` of the PULP benchmark
// package (bench/corpus/rtl-bench-overlay.toml has the hash of the original). The one change:
// `tc_sram` of 512 bits, one port and 8-bit bytes (the data cache banks of CVA6) is
// `cva6_tc_sram_split512`, four columns of 128 bits; every other `tc_sram` is the
// original blackbox leaf.
module tc_sram #(
  parameter int unsigned NumWords     = 32'd1024,
  parameter int unsigned DataWidth    = 32'd128,
  parameter int unsigned ByteWidth    = 32'd8,
  parameter int unsigned NumPorts     = 32'd2,
  parameter int unsigned Latency      = 32'd1,
  parameter              SimInit      = "none",
  parameter bit          PrintSimCfg  = 1'b0,
  parameter              ImplKey      = "none",
  parameter              FPGAImplKey  = "auto",
  parameter int unsigned AddrWidth = (NumWords > 32'd1) ? $clog2(NumWords) : 32'd1,
  parameter int unsigned BeWidth   = (DataWidth + ByteWidth - 32'd1) / ByteWidth,
  parameter type         addr_t    = logic [AddrWidth-1:0],
  parameter type         data_t    = logic [DataWidth-1:0],
  parameter type         be_t      = logic [BeWidth-1:0]
) (
  input  logic                 clk_i,
  input  logic                 rst_ni,
  input  logic  [NumPorts-1:0] req_i,
  input  logic  [NumPorts-1:0] we_i,
  input  addr_t [NumPorts-1:0] addr_i,
  input  data_t [NumPorts-1:0] wdata_i,
  input  be_t   [NumPorts-1:0] be_i,
  output data_t [NumPorts-1:0] rdata_o
);

  if (DataWidth == 32'd512 && NumPorts == 32'd1 && ByteWidth == 32'd8) begin : gen_split512
    cva6_tc_sram_split512 #(
      .NumWords    (NumWords),
      .Latency     (Latency),
      .SimInit     (SimInit),
      .PrintSimCfg (PrintSimCfg),
      .ImplKey     (ImplKey),
      .FPGAImplKey (FPGAImplKey)
    ) i_tc_sram_split512 (
      .clk_i   (clk_i),
      .rst_ni  (rst_ni),
      .req_i   (req_i),
      .we_i    (we_i),
      .addr_i  (addr_i),
      .wdata_i (wdata_i),
      .be_i    (be_i),
      .rdata_o (rdata_o)
    );
  end else begin : gen_blackbox
    (* sram_num_words = NumWords, sram_data_width = DataWidth,
       sram_byte_width = ByteWidth, sram_num_ports = NumPorts,
       sram_latency = Latency, sram_impl_key = ImplKey *)
    tc_sram_blackbox #(
      .NumWords    (NumWords),
      .DataWidth   (DataWidth),
      .ByteWidth   (ByteWidth),
      .NumPorts    (NumPorts),
      .Latency     (Latency),
      .SimInit     (SimInit),
      .PrintSimCfg (PrintSimCfg),
      .ImplKey     (ImplKey),
      .FPGAImplKey (FPGAImplKey)
    ) i_tc_sram_blackbox (.*);
  end

endmodule

// The leaf uses value-parameter widths because yosys-slang blackboxes cannot
// carry type parameters. The public wrapper retains the exact type interface.
(* black_box, syn_black_box = 1 *)
module tc_sram_blackbox #(
  parameter int unsigned NumWords     = 32'd1024,
  parameter int unsigned DataWidth    = 32'd128,
  parameter int unsigned ByteWidth    = 32'd8,
  parameter int unsigned NumPorts     = 32'd2,
  parameter int unsigned Latency      = 32'd1,
  parameter              SimInit      = "none",
  parameter bit          PrintSimCfg  = 1'b0,
  parameter              ImplKey      = "none",
  parameter              FPGAImplKey  = "auto",
  parameter int unsigned AddrWidth = (NumWords > 32'd1) ? $clog2(NumWords) : 32'd1,
  parameter int unsigned BeWidth   = (DataWidth + ByteWidth - 32'd1) / ByteWidth
) (
  input  logic                                 clk_i,
  input  logic                                 rst_ni,
  input  logic [NumPorts-1:0]                  req_i,
  input  logic [NumPorts-1:0]                  we_i,
  input  logic [NumPorts-1:0][AddrWidth-1:0]   addr_i,
  input  logic [NumPorts-1:0][DataWidth-1:0]   wdata_i,
  input  logic [NumPorts-1:0][BeWidth-1:0]     be_i,
  output logic [NumPorts-1:0][DataWidth-1:0]   rdata_o
);
endmodule

// Generic implementation-I/O wrapper used by Snitch and Spatz.
module tc_sram_impl #(
  parameter int unsigned NumWords     = 32'd1024,
  parameter int unsigned DataWidth    = 32'd128,
  parameter int unsigned ByteWidth    = 32'd8,
  parameter int unsigned NumPorts     = 32'd2,
  parameter int unsigned Latency      = 32'd1,
  parameter              SimInit      = "none",
  parameter bit          PrintSimCfg  = 1'b0,
  parameter              ImplKey      = "none",
  parameter type         impl_in_t    = logic,
  parameter type         impl_out_t   = logic,
  // Synthesis metadata defaults to a deterministic tie-off; overrides remain supported.
  parameter impl_out_t   ImplOutSim   = '0,
  parameter int unsigned AddrWidth = (NumWords > 32'd1) ? $clog2(NumWords) : 32'd1,
  parameter int unsigned BeWidth   = (DataWidth + ByteWidth - 32'd1) / ByteWidth,
  parameter type         addr_t    = logic [AddrWidth-1:0],
  parameter type         data_t    = logic [DataWidth-1:0],
  parameter type         be_t      = logic [BeWidth-1:0]
) (
  input  logic                 clk_i,
  input  logic                 rst_ni,
  input  impl_in_t             impl_i,
  output impl_out_t            impl_o,
  input  logic  [NumPorts-1:0] req_i,
  input  logic  [NumPorts-1:0] we_i,
  input  addr_t [NumPorts-1:0] addr_i,
  input  data_t [NumPorts-1:0] wdata_i,
  input  be_t   [NumPorts-1:0] be_i,
  output data_t [NumPorts-1:0] rdata_o
);

  assign impl_o = ImplOutSim;

  tc_sram #(
    .NumWords    (NumWords),
    .DataWidth   (DataWidth),
    .ByteWidth   (ByteWidth),
    .NumPorts    (NumPorts),
    .Latency     (Latency),
    .SimInit     (SimInit),
    .PrintSimCfg (PrintSimCfg),
    .ImplKey     (ImplKey),
    .AddrWidth   (AddrWidth),
    .BeWidth     (BeWidth),
    .addr_t      (addr_t),
    .data_t      (data_t),
    .be_t        (be_t)
  ) i_tc_sram (
    .clk_i,
    .rst_ni,
    .req_i,
    .we_i,
    .addr_i,
    .wdata_i,
    .be_i,
    .rdata_o
  );

endmodule

// A memory of 512 bits, one port and 8-bit bytes as four columns of 128 bits: column k holds
// bits 128k to 128k+127 of the write and read data and the byte enables 16k to 16k+15, the
// enables of exactly those bits, so no enable covers two columns. Clock, reset, request,
// write enable and address go to all four. Each column is a `tc_sram_blackbox` of 128 bits,
// the memory of the instruction cache data arrays.
module cva6_tc_sram_split512 #(
  parameter int unsigned NumWords     = 32'd256,
  parameter int unsigned Latency      = 32'd1,
  parameter              SimInit      = "none",
  parameter bit          PrintSimCfg  = 1'b0,
  parameter              ImplKey      = "none",
  parameter              FPGAImplKey  = "auto",
  parameter int unsigned AddrWidth = (NumWords > 32'd1) ? $clog2(NumWords) : 32'd1
) (
  input  logic                        clk_i,
  input  logic                        rst_ni,
  input  logic [0:0]                  req_i,
  input  logic [0:0]                  we_i,
  input  logic [0:0][AddrWidth-1:0]   addr_i,
  input  logic [0:0][511:0]           wdata_i,
  input  logic [0:0][63:0]            be_i,
  output logic [0:0][511:0]           rdata_o
);

  tc_sram_blackbox #(
    .NumWords    (NumWords),
    .DataWidth   (32'd128),
    .ByteWidth   (32'd8),
    .NumPorts    (32'd1),
    .Latency     (Latency),
    .SimInit     (SimInit),
    .PrintSimCfg (PrintSimCfg),
    .ImplKey     (ImplKey),
    .FPGAImplKey (FPGAImplKey)
  ) i_column0 (
    .clk_i   (clk_i),
    .rst_ni  (rst_ni),
    .req_i   (req_i),
    .we_i    (we_i),
    .addr_i  (addr_i),
    .wdata_i (wdata_i[0][127:0]),
    .be_i    (be_i[0][15:0]),
    .rdata_o (rdata_o[0][127:0])
  );

  tc_sram_blackbox #(
    .NumWords    (NumWords),
    .DataWidth   (32'd128),
    .ByteWidth   (32'd8),
    .NumPorts    (32'd1),
    .Latency     (Latency),
    .SimInit     (SimInit),
    .PrintSimCfg (PrintSimCfg),
    .ImplKey     (ImplKey),
    .FPGAImplKey (FPGAImplKey)
  ) i_column1 (
    .clk_i   (clk_i),
    .rst_ni  (rst_ni),
    .req_i   (req_i),
    .we_i    (we_i),
    .addr_i  (addr_i),
    .wdata_i (wdata_i[0][255:128]),
    .be_i    (be_i[0][31:16]),
    .rdata_o (rdata_o[0][255:128])
  );

  tc_sram_blackbox #(
    .NumWords    (NumWords),
    .DataWidth   (32'd128),
    .ByteWidth   (32'd8),
    .NumPorts    (32'd1),
    .Latency     (Latency),
    .SimInit     (SimInit),
    .PrintSimCfg (PrintSimCfg),
    .ImplKey     (ImplKey),
    .FPGAImplKey (FPGAImplKey)
  ) i_column2 (
    .clk_i   (clk_i),
    .rst_ni  (rst_ni),
    .req_i   (req_i),
    .we_i    (we_i),
    .addr_i  (addr_i),
    .wdata_i (wdata_i[0][383:256]),
    .be_i    (be_i[0][47:32]),
    .rdata_o (rdata_o[0][383:256])
  );

  tc_sram_blackbox #(
    .NumWords    (NumWords),
    .DataWidth   (32'd128),
    .ByteWidth   (32'd8),
    .NumPorts    (32'd1),
    .Latency     (Latency),
    .SimInit     (SimInit),
    .PrintSimCfg (PrintSimCfg),
    .ImplKey     (ImplKey),
    .FPGAImplKey (FPGAImplKey)
  ) i_column3 (
    .clk_i   (clk_i),
    .rst_ni  (rst_ni),
    .req_i   (req_i),
    .we_i    (we_i),
    .addr_i  (addr_i),
    .wdata_i (wdata_i[0][511:384]),
    .be_i    (be_i[0][63:48]),
    .rdata_o (rdata_o[0][511:384])
  );

endmodule

// Top of the place and route flow of cva6.default (`xtask-stack/src/pulp/sdc_overlay.rs`):
// `cva6` without its verification probes and the coprocessor interface. `rvfi_probes_o` is a
// probe output that the RTL says may be left open when not used, and CvxifEn is 0 in the default
// configuration, so `cvxif_req_o` is a constant and `cvxif_resp_i` is unread. A chip has none of
// these as pins; as pins they are 7,600 of the 8,446 ports.
module cva6_noprobe (
    input  logic        clk_i,
    input  logic        rst_ni,
    input  logic [63:0] boot_addr_i,
    input  logic [63:0] hart_id_i,
    input  logic [1:0]  irq_i,
    input  logic        ipi_i,
    input  logic        time_irq_i,
    input  logic        debug_req_i,
    input  logic        clic_irq_valid_i,
    input  logic [7:0]  clic_irq_id_i,
    input  logic [7:0]  clic_irq_level_i,
    input  logic [1:0]  clic_irq_priv_i,
    input  logic        clic_irq_v_i,
    input  logic [5:0]  clic_irq_vsid_i,
    input  logic        clic_irq_shv_i,
    output logic        clic_irq_ready_o,
    input  logic        clic_kill_req_i,
    output logic        clic_kill_ack_o,
    output logic [469:0] noc_req_o,
    input  logic [209:0] noc_resp_i
);
  cva6 i_cva6 (
      .clk_i,
      .rst_ni,
      .boot_addr_i,
      .hart_id_i,
      .irq_i,
      .ipi_i,
      .time_irq_i,
      .debug_req_i,
      .clic_irq_valid_i,
      .clic_irq_id_i,
      .clic_irq_level_i,
      .clic_irq_priv_i (riscv::priv_lvl_t'(clic_irq_priv_i)),
      .clic_irq_v_i,
      .clic_irq_vsid_i,
      .clic_irq_shv_i,
      .clic_irq_ready_o,
      .clic_kill_req_i,
      .clic_kill_ack_o,
      .rvfi_probes_o(),
      .cvxif_req_o(),
      .cvxif_resp_i('0),
      .noc_req_o,
      .noc_resp_i
  );
endmodule
