// Canonical exchange builder (`sc-slang-exchange` version 1) with C ABI for the Ada GHDL walker.
#pragma once

#include <cstdint>
#include <string>

#ifdef __cplusplus
namespace sc {
struct ExchangeBuilder;
ExchangeBuilder* createBuilder(std::string workerVersion);
void destroyBuilder(ExchangeBuilder* b);
std::string finishBuilderJson(ExchangeBuilder* b);
} // namespace sc
#endif

extern "C" {

typedef struct ScSpan {
    uint32_t file;
    uint32_t start;
    uint32_t end;
} ScSpan;

// Files, diagnostics, constructs
uint32_t sc_b_add_file(void* b, const char* path, uint32_t len);
// severity: 0=error, 1=warning, 2=note; has_span: 0 or 1
void sc_b_add_diag(void* b, int severity, const char* name, uint32_t name_len,
                   const char* msg, uint32_t msg_len, int has_span, ScSpan span);
uint32_t sc_b_add_construct(void* b, const char* ctx, uint32_t ctx_len,
                            const char* name, uint32_t name_len, ScSpan span);

// Types (interned, element/field types must already exist)
uint32_t sc_b_type_bits(void* b, uint32_t width, int is_signed, int four_state,
                        const int32_t* packed_pairs, uint32_t num_packed);
uint32_t sc_b_type_array(void* b, uint32_t elem_ty, int32_t left, int32_t right);
uint32_t sc_b_type_struct_begin(void* b);
void sc_b_type_struct_field(void* b, uint32_t handle, const char* name, uint32_t name_len,
                            uint32_t field_ty);
uint32_t sc_b_type_struct_end(void* b, uint32_t handle);

// Modules (post-order: callees finished before callers)
void sc_b_module_begin(void* b, const char* def_name, uint32_t def_len, ScSpan span);
void sc_b_module_param(void* b, const char* name, uint32_t name_len,
                       const char* val, uint32_t val_len);
// dir: 0=in, 1=out, 2=inout
void sc_b_module_port(void* b, const char* name, uint32_t name_len, int dir, uint32_t var_idx);
// kind: 0=wire, 1=tri, 2=uwire, 3=variable, 4=local; init_expr: UINT32_MAX for null
uint32_t sc_b_module_var(void* b, const char* name, uint32_t name_len, int kind,
                         uint32_t ty, uint32_t init_expr, int keep, ScSpan span);
void sc_b_module_var_set_init(void* b, uint32_t var_idx, uint32_t init_expr);
void sc_b_module_var_set_keep(void* b, uint32_t var_idx, int keep);
void sc_b_module_var_set_kind(void* b, uint32_t var_idx, int kind);
void sc_b_module_assign(void* b, uint32_t lhs, uint32_t rhs, ScSpan span);
// proc_kind: 0=always_comb, 1=always_ff, 2=always_latch, 3=always
// timing_kind: 0=none, 1=implicit, 2=events
// edges: array of (0=pos, 1=neg, 2=any), event_exprs: array of expr indices
void sc_b_module_proc(void* b, int proc_kind, int timing_kind,
                      const int* edges, const uint32_t* event_exprs, uint32_t num_events,
                      uint32_t body_stmt, ScSpan span);
// Inst: callee_mod == UINT32_MAX -> library cell (lib_cell non-null)
// conns[i] == UINT32_MAX -> null connection
void sc_b_module_inst(void* b, const char* name, uint32_t name_len,
                      uint32_t callee_mod, const char* lib_cell, uint32_t lib_cell_len,
                      const char* const* conn_names, const uint32_t* conn_name_lens,
                      const uint32_t* conns, uint32_t num_conns, ScSpan span);
// Sub: ret_var == UINT32_MAX -> void
uint32_t sc_b_module_sub(void* b, const char* name, uint32_t name_len,
                         uint32_t ret_var, const int* arg_dirs, const uint32_t* arg_vars,
                         uint32_t num_args, uint32_t body_stmt, ScSpan span);
uint32_t sc_b_module_end(void* b);
void sc_b_add_top(void* b, uint32_t mod_idx);

// Expressions (in current module)
uint32_t sc_b_expr_const(void* b, const char* val_hex, uint32_t val_len,
                         const char* x_hex, uint32_t x_len,
                         const char* z_hex, uint32_t z_len,
                         uint32_t ty, ScSpan span);
uint32_t sc_b_expr_const_u64(void* b, uint64_t val, uint32_t ty, ScSpan span);
uint32_t sc_b_expr_ref(void* b, uint32_t var_idx, uint32_t ty, ScSpan span);
// unary op: 0=plus,1=neg,2=not,3=and_r,4=or_r,5=xor_r,6=nand_r,7=nor_r,8=xnor_r,9=lnot
uint32_t sc_b_expr_unary(void* b, int op, uint32_t a, uint32_t ty, ScSpan span);
// bin op: 0=add,1=sub,2=mul,3=div,4=mod,5=pow,6=and,7=or,8=xor,9=xnor,
//         10=eq,11=ne,12=ceq,13=cne,14=weq,15=wne,16=lt,17=le,18=gt,19=ge,
//         20=land,21=lor,22=limp,23=leqv,24=shl,25=shr,26=ashl,27=ashr
uint32_t sc_b_expr_binary(void* b, int op, uint32_t a, uint32_t b_expr, uint32_t ty, ScSpan span);
uint32_t sc_b_expr_cond(void* b, uint32_t c, uint32_t a, uint32_t b_expr, uint32_t ty, ScSpan span);
uint32_t sc_b_expr_concat(void* b, const uint32_t* items, uint32_t count, uint32_t ty, ScSpan span);
uint32_t sc_b_expr_repl(void* b, uint32_t count, uint32_t a, uint32_t ty, ScSpan span);
// conv_kind: 0=resize, 1=keep
uint32_t sc_b_expr_conv(void* b, int conv_kind, uint32_t a, uint32_t ty, ScSpan span);
uint32_t sc_b_expr_index(void* b, uint32_t base, uint32_t index,
                         int32_t left, int32_t right, uint32_t elem, uint32_t ty, ScSpan span);
uint32_t sc_b_expr_range(void* b, uint32_t base, int64_t msb, int64_t lsb,
                         int32_t left, int32_t right, uint32_t elem, uint32_t ty, ScSpan span);
// part_dir: 0=up, 1=down
uint32_t sc_b_expr_part(void* b, uint32_t base, uint32_t start, uint32_t width, int part_dir,
                        int32_t left, int32_t right, uint32_t elem, uint32_t ty, ScSpan span);
uint32_t sc_b_expr_field(void* b, uint32_t base, uint32_t field_idx, uint32_t ty, ScSpan span);
uint32_t sc_b_expr_call(void* b, uint32_t sub_idx, const uint32_t* args, uint32_t num_args,
                        uint32_t ty, ScSpan span);
uint32_t sc_b_expr_pattern(void* b, const uint32_t* items, uint32_t count, uint32_t ty, ScSpan span);
// op: -1 for plain assign, else bin op code
uint32_t sc_b_expr_assign(void* b, uint32_t lhs, uint32_t rhs, int nonblocking, int op,
                          uint32_t ty, ScSpan span);
uint32_t sc_b_expr_unsupported(void* b, uint32_t use_idx, uint32_t ty, ScSpan span);

// Statements (in current module)
uint32_t sc_b_stmt_empty(void* b, ScSpan span);
uint32_t sc_b_stmt_block(void* b, const uint32_t* items, uint32_t count, ScSpan span);
uint32_t sc_b_stmt_expr(void* b, uint32_t expr_idx, ScSpan span);
uint32_t sc_b_stmt_local(void* b, uint32_t var_idx, uint32_t init_expr, ScSpan span);
// else_stmt: UINT32_MAX for null; check: 0=none, 1=unique, 2=unique0, 3=priority
uint32_t sc_b_stmt_if(void* b, uint32_t cond, uint32_t then_stmt, uint32_t else_stmt,
                      int check, ScSpan span);
// Case builder
uint32_t sc_b_case_begin(void* b, int case_kind, int check, uint32_t sel, ScSpan span);
void sc_b_case_item(void* b, uint32_t case_handle, const uint32_t* matches, uint32_t num_matches,
                    const uint32_t* range_lo, const uint32_t* range_hi, uint32_t num_ranges,
                    uint32_t body_stmt);
void sc_b_case_default(void* b, uint32_t case_handle, uint32_t default_stmt);
uint32_t sc_b_case_end(void* b, uint32_t case_handle);

// cond_expr: UINT32_MAX for null
uint32_t sc_b_stmt_for(void* b, const uint32_t* init_stmts, uint32_t num_init,
                       uint32_t cond_expr, const uint32_t* step_exprs, uint32_t num_step,
                       uint32_t body_stmt, ScSpan span);
uint32_t sc_b_stmt_while(void* b, uint32_t cond_expr, uint32_t body_stmt, ScSpan span);
uint32_t sc_b_stmt_break(void* b, ScSpan span);
uint32_t sc_b_stmt_continue(void* b, ScSpan span);
// expr_idx: UINT32_MAX for null
uint32_t sc_b_stmt_return(void* b, uint32_t expr_idx, ScSpan span);
uint32_t sc_b_stmt_unsupported(void* b, uint32_t use_idx, ScSpan span);

// Query helpers
uint32_t sc_b_type_width(void* b, uint32_t ty);
int sc_b_type_is_signed(void* b, uint32_t ty);
int sc_b_type_is_four_state(void* b, uint32_t ty);
uint32_t sc_b_expr_type(void* b, uint32_t expr_idx);
uint32_t sc_b_var_type(void* b, uint32_t var_idx);

} // extern "C"
