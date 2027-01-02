// A task with outputs, one of them read later, among nonblocking assignments (IEEE 1800-2023 13.5).
module comb_nb_task (input logic [3:0] a, input logic [3:0] b, output logic [3:0] y, output logic [3:0] z);
  task automatic swap_add(input logic [3:0] p, output logic [3:0] s, output logic [3:0] r);
    s = p + b;
    r = {p[1:0], p[3:2]};
  endtask
  logic [3:0] s, r;
  always_comb begin
    swap_add(a, s, r);
    y <= s ^ r;
    swap_add(s, s, r);
    z <= s ^ r;
  end
endmodule
