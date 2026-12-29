// `$bits` in the condition of a loop, of a vector, an unpacked array, a struct with an enum member and
// a type (IEEE 1800-2023 20.6.2): the number of bits of the type.
package comb_bits_loop_pkg;
  typedef enum logic [2:0] {A = 3'd1, B = 3'd4} kind_e;
  typedef struct packed {
    kind_e      kind;
    logic [1:0] n;
  } item_t;
endpackage

module comb_bits_loop (
    input  logic [2:0] be,
    input  logic [5:0] w,
    output logic [5:0] y_vec,
    output logic [7:0] y_arr,
    output logic [7:0] y_item,
    output logic [7:0] y_type
);
  logic [1:0] mem[3];
  comb_bits_loop_pkg::item_t item;
  assign mem[0] = w[1:0];
  assign mem[1] = w[3:2];
  assign mem[2] = w[5:4];
  assign item   = {comb_bits_loop_pkg::kind_e'(w[4:2]), w[1:0]};

  always_comb begin
    y_vec = '0;
    for (int i = 0; i < $bits(be); i++) begin
      if (be[i]) y_vec[i*2+:2] = w[i*2+:2];
    end
  end

  always_comb begin
    y_arr = '0;
    for (int i = 0; i < $bits(mem); i++) y_arr[i] = mem[i/2][i%2] ^ be[0];
  end

  always_comb begin
    y_item = '0;
    for (int i = 0; i < $bits(item); i++) y_item[i] = ~item[i];
  end

  always_comb begin
    y_type = '1;
    for (int i = $bits(comb_bits_loop_pkg::item_t) - 1; i >= 0; i--) y_type[i] = item[i] & be[1];
  end
endmodule
