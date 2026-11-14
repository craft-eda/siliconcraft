// Loops in separate always_comb blocks write different fields of the elements of an array of
// structs (the shape of the register map of a USB device): the fields are disjoint, so no bit has
// two drivers.
module loop_struct_fields (
  input  logic [3:0] a,
  input  logic [3:0] b,
  output logic [3:0] rdy_de,
  output logic [3:0] pend_d,
  output logic [3:0] pend_de
);
  typedef struct packed {
    logic d;
    logic de;
  } field_t;
  typedef struct packed {
    field_t rdy;
    field_t pend;
  } entry_t;
  typedef struct packed {
    entry_t [3:0] configin;
  } hw2reg_t;
  hw2reg_t hw2reg;

  always_comb begin : proc_rdy
    for (int i = 0; i < 4; i++) begin
      hw2reg.configin[i].rdy.de = a[i];
      hw2reg.configin[i].rdy.d  = 1'b0;
    end
  end
  always_comb begin : proc_pend
    for (int i = 0; i < 4; i++) begin
      hw2reg.configin[i].pend.de = b[i];
      hw2reg.configin[i].pend.d  = a[i] | b[i];
    end
  end

  always_comb begin
    for (int i = 0; i < 4; i++) begin
      rdy_de[i]  = hw2reg.configin[i].rdy.de;
      pend_d[i]  = hw2reg.configin[i].pend.d;
      pend_de[i] = hw2reg.configin[i].pend.de;
    end
  end
endmodule
