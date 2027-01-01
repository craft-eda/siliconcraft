// Reads of a combinational procedure in front of its assignment of the same bits. Each `early_*`
// variable is such a read (RTL0285): simulation reads the value of the previous run (IEEE
// 1800-2023 10.4.1) and the assignment does not run the procedure again (9.2.2.2.1, 9.4.2), the
// logic has the new value. Each `fine_*` variable is not: another rule names the fault or there
// is none.
module comb_read_order (
    input  logic       clk,
    input  logic [3:0] a,
    input  logic [3:0] b,
    input  logic       c,
    input  logic       d,
    input  logic [1:0] i,
    output logic [3:0] o[47]
);
  typedef struct packed {
    logic [1:0] hi;
    logic [1:0] lo;
  } pair_t;

  // ---- one variable for each kind of procedure ----

  logic [3:0] early_comb, early_star, early_listed, early_unlisted, early_latch;

  always_comb begin
    o[0] = {3'b0, a == early_comb};
    early_comb = a + b;
  end
  always @* begin
    o[1] = early_star;
    early_star = a;
  end
  // A list that names the variable does not help: the procedure is not waiting at it.
  always @(a or early_listed) begin
    o[2] = early_listed;
    early_listed = a;
  end
  // The list is not the fault: with the assignment in front it needs no more names.
  always @(a) begin
    o[3] = early_unlisted;
    early_unlisted = a;
  end
  always_latch
    if (c) begin
      o[4] = early_latch;
      early_latch = a;
    end

  // ---- by bits ----

  pair_t early_member;
  logic [3:0] early_path, early_loop, early_select;
  logic [1:0] early_at;
  pair_t early_field[4];
  pair_t early_element[4];

  // Only `hi` is read before its assignment.
  always_comb begin
    early_member.lo = a[1:0];
    o[5] = {early_member.hi, early_member.lo};
    early_member.hi = b[1:0];
  end
  // Assigned in front of the read on some paths only.
  always_comb begin
    if (c) early_path = a;
    o[6] = early_path;
    early_path = b;
  end
  // Iteration 0 reads bit 3 and iteration 1 bit 2, which iterations 3 and 2 assign.
  always_comb
    for (int k = 0; k < 4; k++) begin
      o[7][k] = early_loop[3-k];
      early_loop[k] = a[k];
    end
  // The index can name bits 3 and 2, which are assigned later.
  always_comb begin
    early_select[1:0] = a[1:0];
    o[8] = {3'b0, early_select[i]};
    early_select[3:2] = b[1:0];
  end
  // The index of an assignment is read at its place.
  always_comb begin
    o[9] = '0;
    o[9][early_at] = 1'b1;
    early_at = i;
  end
  // One member of an element with a computed index.
  always_comb begin
    for (int k = 0; k < 4; k++) early_field[k].lo = a[1:0];
    o[10] = {early_field[i].lo, early_field[i].hi};
    for (int k = 0; k < 4; k++) early_field[k].hi = b[1:0];
  end
  // The assignment has the computed index: it can reach `hi` of each element, never `lo`.
  always_comb begin
    o[11] = early_element[1];
    early_element[i].hi = a[1:0];
  end

  // The first read is of `lo`, the first assignment of `hi`.
  pair_t early_first;
  always_comb begin
    o[38][1:0] = early_first.lo;
    o[38][3:2] = early_first.hi;
    early_first.hi = a[1:0];
    early_first.lo = b[1:0];
  end
  // A bit of a vector with a computed index.
  logic [3:0] early_bit;
  always_comb begin
    o[39] = {3'b0, early_bit[2]};
    early_bit[i] = c;
  end
  // The index reaches bits 1:0 of each group of four.
  logic [15:0] early_group;
  always_comb begin
    o[43] = early_group[7:4];
    early_group[4*i+:2] = a[1:0];
  end
  // An index that is a constant once its `and` is folded.
  logic [3:0] early_folded[4];
  always_comb begin
    o[44] = early_folded[0] ^ early_folded[1];
    early_folded[i&2'd0] = a;
  end
  // The list misses the bits that another process assigns, and the body reads the others early.
  logic [3:0] early_partly;
  assign early_partly[3:2] = b[1:0];
  always @(a) begin
    o[40] = early_partly;
    early_partly[1:0] = a[1:0];
  end

  // ---- subroutines ----

  logic [3:0] early_function, early_output, early_inner;

  function automatic void set_function();
    o[12] = early_function;
    early_function = a;
  endfunction
  always_comb set_function();

  task automatic copy(input logic [3:0] from, output logic [3:0] to);
    to = from;
  endtask
  always_comb begin
    o[13] = early_output;
    copy(a, early_output);
  end

  function automatic logic [3:0] plus_inner(input logic [3:0] x);
    return x + early_inner;
  endfunction
  always_comb begin
    o[14] = plus_inner(b);
    early_inner = a;
  end

  // A variable of a block that is not automatic keeps its value between the runs (6.21).
  always_comb begin
    logic [3:0] early_block;
    o[37] = early_block;
    early_block = a;
  end

  // ---- with a latch, which is a fault of its own ----

  logic [3:0] early_held;

  always_comb begin
    o[15] = early_held;
    if (c) early_held = a;
  end

  // ---- nonblocking assignments take effect after the body ----

  logic [3:0] early_nb, early_nb_below, early_nb_function;

  always_comb begin
    early_nb <= a;
    o[16] <= early_nb;
  end
  always_comb begin
    o[17] <= early_nb_below;
    early_nb_below <= a;
  end
  function automatic logic [3:0] plus_nb(input logic [3:0] x);
    return x + early_nb_function;
  endfunction
  // `@*` names `b`, not what the function reads (9.2.2.2.2).
  always @* begin
    early_nb_function <= a;
    o[18] <= plus_nb(b);
  end

  // ---- no such read ----

  logic [3:0] fine_default, fine_undriven, fine_other, fine_hold, fine_branch, fine_not;
  logic [3:0] fine_nb_star, fine_nb_listed, fine_nb_unlisted, fine_dead, fine_return;
  logic [3:0] fine_case, fine_size, fine_clocked, fine_sel, fine_and;
  logic [7:0] fine_index;
  pair_t fine_member;

  always_comb begin
    fine_member.hi = a[1:0];
    o[19] = {2'b0, fine_member.hi};
    fine_member.lo = b[1:0];
  end
  always_comb begin
    fine_default = '0;
    o[20] = fine_default;
    fine_default = a;
  end
  always_comb begin
    fine_undriven[0] = a[0];
    o[21] = {3'b0, fine_undriven[1]};
  end
  assign fine_other[3:2] = b[1:0];
  always_comb begin
    o[22] = {2'b0, fine_other[3:2]};
    fine_other[1:0] = a[1:0];
  end
  // The read of the paths without `c` is the one of a latch, in simulation too.
  always_comb begin
    if (c) fine_hold = a;
    o[23] = fine_hold;
  end
  // The read is without `c`, the second assignment with it.
  logic [3:0] fine_again;
  always_comb begin
    if (c) fine_again = a;
    o[42] = fine_again;
    if (c) fine_again = b;
  end
  always_comb begin
    o[24] = '0;
    if (c) o[24] = fine_branch;
    else fine_branch = a;
  end
  always_comb begin
    o[25] = '0;
    if (c) o[25] = fine_not;
    if (!c) fine_not = a;
  end
  // The new value is an event of the list, which runs the procedure again (9.4.2.2, 9.4.2).
  always @* begin
    fine_nb_star <= a;
    o[26] <= fine_nb_star;
  end
  always @(a or fine_nb_listed) begin
    fine_nb_listed <= a;
    o[27] <= fine_nb_listed;
  end
  always @(a) begin
    fine_nb_unlisted <= a;
    o[28] <= fine_nb_unlisted;
  end
  always_comb begin
    automatic logic [3:0] fine_local;
    o[29] = fine_local;
    fine_local = a;
  end
  always_comb begin
    o[30] = b;
    if (1'b0) o[30] = fine_dead;
    fine_dead = a;
  end
  function automatic void set_return();
    o[31] = '0;
    if (c) begin
      o[31] = fine_return;
      return;
    end
    fine_return = a;
  endfunction
  always_comb set_return();
  always_comb begin
    o[32] = '0;
    case (i)
      2'd0: o[32] = fine_case;
      2'd1: fine_case = a;
      default: fine_case = b;
    endcase
  end
  always_comb begin
    int k;
    k = 2;
    fine_index[3:0] = a;
    o[33] = {2'b0, fine_index[k-:2]};
    k = 6;
    fine_index[7:4] = b;
    if (fine_index[k]) o[33][3] = 1'b1;
  end
  // The read is in the `else` branch, the assignment where the condition holds.
  logic [3:0] fine_else;
  always_comb begin
    if (c) o[45] = b;
    else o[45] = fine_else;
    if (c) fine_else = a;
  end
  // The read is on the paths that did not return.
  logic [3:0] fine_live;
  function automatic void get_live();
    o[46] = b;
    if (c) return;
    o[46] = fine_live;
  endfunction
  always_comb begin
    get_live();
    if (c) fine_live = a;
  end
  // The index can name any element, and the member that it reads is assigned.
  pair_t fine_field[4];
  always_comb begin
    for (int k = 0; k < 4; k++) fine_field[k].lo = a[1:0];
    o[41] = {2'b0, fine_field[i].lo};
    for (int k = 0; k < 4; k++) fine_field[k].hi = b[1:0];
  end
  always_comb fine_size = a & {$bits(fine_size) {c}};
  assign o[34] = fine_size;
  always_ff @(posedge clk) begin
    o[35] = fine_clocked;
    fine_clocked = a;
  end
  always_comb begin
    o[36] = '0;
    if (fine_sel[1]) o[36] = fine_and;
    if (!(fine_sel[1] || d)) fine_and = a;
  end
  assign fine_sel = a;
endmodule
