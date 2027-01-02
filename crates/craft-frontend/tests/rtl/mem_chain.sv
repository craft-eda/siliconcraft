// A chain of 32 `else if` writes: the enable of each write is its own hit and no earlier one,
// built with one running condition.
module mem_chain (
    input  logic       clk,
    input  logic [5:0] sel,
    input  logic [7:0] d,
    input  logic [1:0] raddr,
    output logic [7:0] rdata
);
  logic [7:0] mem [0:3];

  always_ff @(posedge clk) begin
    if (sel == 6'd0) mem[0] <= d;
    else
    if (sel == 6'd1) mem[1] <= d;
    else
    if (sel == 6'd2) mem[2] <= d;
    else
    if (sel == 6'd3) mem[3] <= d;
    else
    if (sel == 6'd4) mem[0] <= d;
    else
    if (sel == 6'd5) mem[1] <= d;
    else
    if (sel == 6'd6) mem[2] <= d;
    else
    if (sel == 6'd7) mem[3] <= d;
    else
    if (sel == 6'd8) mem[0] <= d;
    else
    if (sel == 6'd9) mem[1] <= d;
    else
    if (sel == 6'd10) mem[2] <= d;
    else
    if (sel == 6'd11) mem[3] <= d;
    else
    if (sel == 6'd12) mem[0] <= d;
    else
    if (sel == 6'd13) mem[1] <= d;
    else
    if (sel == 6'd14) mem[2] <= d;
    else
    if (sel == 6'd15) mem[3] <= d;
    else
    if (sel == 6'd16) mem[0] <= d;
    else
    if (sel == 6'd17) mem[1] <= d;
    else
    if (sel == 6'd18) mem[2] <= d;
    else
    if (sel == 6'd19) mem[3] <= d;
    else
    if (sel == 6'd20) mem[0] <= d;
    else
    if (sel == 6'd21) mem[1] <= d;
    else
    if (sel == 6'd22) mem[2] <= d;
    else
    if (sel == 6'd23) mem[3] <= d;
    else
    if (sel == 6'd24) mem[0] <= d;
    else
    if (sel == 6'd25) mem[1] <= d;
    else
    if (sel == 6'd26) mem[2] <= d;
    else
    if (sel == 6'd27) mem[3] <= d;
    else
    if (sel == 6'd28) mem[0] <= d;
    else
    if (sel == 6'd29) mem[1] <= d;
    else
    if (sel == 6'd30) mem[2] <= d;
    else
    if (sel == 6'd31) mem[3] <= d;
    else mem[3] <= ~d;
  end

  assign rdata = mem[raddr];
endmodule
