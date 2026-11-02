// The bound of a loop in a function is a field of a constant struct argument (the region
// checks of a core configuration).
package loop_struct_bound_pkg;
  localparam int unsigned NrMaxRules = 4;

  typedef struct {
    int unsigned NrRules;
    logic [63:0] Base[NrMaxRules];
    logic [63:0] Len[NrMaxRules];
  } cfg_t;

  localparam cfg_t Cfg = '{
      NrRules: 3,
      Base: '{64'h1000, 64'h2000, 64'h3000, 64'h0},
      Len: '{64'h100, 64'h100, 64'h100, 64'h0}
  };

  function automatic logic inside_regions(cfg_t C, logic [63:0] address);
    logic [NrMaxRules-1:0] pass;
    pass = '0;
    for (int unsigned k = 0; k < C.NrRules; k++) begin
      pass[k] = address >= C.Base[k] && address < C.Base[k] + C.Len[k];
    end
    return |pass;
  endfunction
endpackage

module loop_struct_bound (
    input  logic [63:0] address,
    output logic        hit
);
  assign hit = loop_struct_bound_pkg::inside_regions(loop_struct_bound_pkg::Cfg, address);
endmodule
