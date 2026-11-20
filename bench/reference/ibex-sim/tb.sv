// Testbench of `ibex.minimal` (`ibex_minimal_synth`, the RTL the flow synthesises): a clock, a
// reset, one memory on the instruction and the data port and the end of the program. Verilator
// builds it with `--binary --trace-fst` (`bench timing-correlate --rtl-trace`).
//
// The clock has the period of the clock of the constraints of the routed reference run
// (`bench/reference/ibex-routed/flow.sdc`, 13 ns), so that the data activity of a trace and the
// clock activity of the constraints are per ns of the same clock.
//
// Plusargs: `+program=FILE` (words of 8 hex digits, one per line, the first at `MEM_BASE`),
// `+trace=FILE` (the FST file), `+max_cycles=N` (default 2000000).
//
// The memory grants a request in the cycle it is made and answers in the next one. A store to
// `HALT_ADDR` ends the run: the value 0 is a pass, any other value a failure of the program. An
// `ecall` ends it through the trap handler of `crt0.S`, which does the same store. A load or a
// store outside the memory (other than the store to `HALT_ADDR`) fails the run.

module ibex_tb;
  import ibex_pkg::*;
  import oseda_bench_ibex_pkg::*;

  localparam logic [31:0] MEM_BASE  = 32'h0010_0000;
  localparam int unsigned MEM_WORDS = 16384;
  localparam logic [31:0] HALT_ADDR = 32'h0002_0000;

  logic clk_i = 1'b0;
  // High at the start and low from time 1, so the reset has an edge (flops behind a gated clock
  // are reset by it).
  logic rst_ni = 1'b1;
  ibex_inputs_t inputs;
  ibex_outputs_t outputs;

  ibex_minimal_synth dut (
    .clk_i,
    .rst_ni,
    .test_en_i(1'b0),
    .ram_cfg_icache_tag_i('0),
    .ram_cfg_icache_data_i('0),
    .hart_id_i(32'd0),
    .boot_addr_i(MEM_BASE),
    .irq_software_i(1'b0),
    .irq_timer_i(1'b0),
    .irq_external_i(1'b0),
    .irq_fast_i(15'd0),
    .irq_nm_i(1'b0),
    .scramble_key_valid_i(1'b0),
    .scramble_key_i('0),
    .scramble_nonce_i('0),
    .debug_req_i(1'b0),
    .fetch_enable_i(ibex_pkg::IbexMuBiOn),
    .mcounteren_writable_i(ibex_pkg::IbexMuBiOn),
    .scan_rst_ni(1'b1),
    .inputs_i(inputs),
    .outputs_o(outputs)
  );

  logic [31:0] mem [MEM_WORDS];

  wire        instr_req  = outputs.instr_req_o;
  wire [31:0] instr_addr = outputs.instr_addr_o;
  wire        data_req   = outputs.data_req_o;
  wire        data_we    = outputs.data_we_o;
  wire [3:0]  data_be    = outputs.data_be_o;
  wire [31:0] data_addr  = outputs.data_addr_o;
  wire [31:0] data_wdata = outputs.data_wdata_o;

  function automatic bit in_mem(input logic [31:0] a);
    return a >= MEM_BASE && a < MEM_BASE + MEM_WORDS * 4;
  endfunction

  function automatic logic [31:0] word_of(input logic [31:0] a);
    return in_mem(a) ? mem[(a - MEM_BASE) >> 2] : 32'd0;
  endfunction

  logic        instr_rvalid, data_rvalid;
  logic [31:0] instr_rdata, data_rdata;

  // The grant is the request, in the same cycle (no wait states).
  always_comb begin
    inputs = '0;
    inputs.instr_gnt_i    = instr_req;
    inputs.instr_rvalid_i = instr_rvalid;
    inputs.instr_rdata_i  = instr_rdata;
    inputs.data_gnt_i     = data_req;
    inputs.data_rvalid_i  = data_rvalid;
    inputs.data_rdata_i   = data_rdata;
  end

  longint unsigned cycle = 0;
  logic            halted = 1'b0;
  logic [31:0]     halt_code;

  always_ff @(posedge clk_i) begin
    cycle <= cycle + 1;
    instr_rvalid <= 1'b0;
    data_rvalid  <= 1'b0;
    if (rst_ni) begin
      if (instr_req) begin
        instr_rvalid <= 1'b1;
        instr_rdata  <= word_of(instr_addr);
      end
      if (data_req) begin
        data_rvalid <= 1'b1;
        if (data_we && data_addr == HALT_ADDR) begin
          halted    <= 1'b1;
          halt_code <= data_wdata;
        end else if (!in_mem(data_addr)) begin
          $fatal(1, "TEST FAILED: data access outside the memory at 0x%08x", data_addr);
        end else if (data_we) begin
          for (int b = 0; b < 4; b++) begin
            if (data_be[b]) mem[(data_addr - MEM_BASE) >> 2][8*b +: 8] <= data_wdata[8*b +: 8];
          end
        end else begin
          data_rdata <= word_of(data_addr);
        end
      end
    end
  end

  always #6.5 clk_i = ~clk_i;

  string       program_file;
  string       trace_file;
  longint unsigned max_cycles;

  initial begin
    if (!$value$plusargs("program=%s", program_file)) $fatal(1, "TEST FAILED: no +program=FILE");
    if (!$value$plusargs("trace=%s", trace_file)) $fatal(1, "TEST FAILED: no +trace=FILE");
    if (!$value$plusargs("max_cycles=%d", max_cycles)) max_cycles = 2000000;
    for (int i = 0; i < MEM_WORDS; i++) mem[i] = 32'd0;
    $readmemh(program_file, mem);
    $dumpfile(trace_file);
    $dumpvars(0, ibex_tb);
    #1 rst_ni = 1'b0;
    repeat (10) @(posedge clk_i);
    rst_ni <= 1'b1;
  end

  always @(posedge clk_i) begin
    if (halted) begin
      if (halt_code == 32'd0) begin
        $display("TEST PASSED cycles=%0d", cycle);
        $finish;
      end else begin
        $fatal(1, "TEST FAILED code=0x%08x cycles=%0d", halt_code, cycle);
      end
    end else if (cycle >= max_cycles) begin
      $fatal(1, "TEST FAILED: no end after %0d cycles", cycle);
    end
  end
endmodule
