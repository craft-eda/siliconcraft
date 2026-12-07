// Runs one mockturtle pass on a combinational AIGER file for `cargo xtask oracle logic`.
//
//   mockturtle-driver <pass> <in.aig> <out.aig>
//
// Passes (all parameters fixed here; every other parameter is the mockturtle default):
//   balance               AIG balancing (`aig_balance`).
//   sop-balance           SOP balancing with 4-input cuts (the defaults of `balancing_params`).
//   xag-balance           `xag_balance` (minimize_levels, fast_mode) on the XAG of the input.
//   cut-rewrite-xag-npn   `cut_rewriting` with `xag_npn_resynthesis`, 4-input cuts, no zero gain.
//   rewrite-exact         `rewrite` with `exact_library` over the complete XAG NPN database,
//                         4-input cuts, no zero gain (the form of experiments/rewrite.cpp).
//   refactor-sop          `refactoring` with `sop_factoring`, cone of at most 10 inputs.
//   refactor-dsd          `refactoring` with `dsd_resynthesis` (fallback `sop_factoring`), 10.
//   sim-resub             `sim_resubstitution`, 8 inputs, 150 divisors, 2 inserts.
//   aig-resub             `aig_resubstitution`, the same parameters.
//   functional-reduction  `functional_reduction`, the defaults.
// The XAG passes read the AIG into an XAG and write the result as an AIG (an XOR gate becomes
// three ANDs). The result is written as binary AIGER and one line of JSON is printed: {"pass",
// "ands", "levels"}. No time is printed, so a run with the same input gives the same line. An
// unknown pass, an unreadable input or a sequential input or an output file that cannot be
// written is an error (exit 1, a message on stderr).
#include <cstdio>
#include <fstream>
#include <string>

#include <lorina/aiger.hpp>
#include <mockturtle/algorithms/aig_balancing.hpp>
#include <mockturtle/algorithms/balancing.hpp>
#include <mockturtle/algorithms/balancing/sop_balancing.hpp>
#include <mockturtle/algorithms/cleanup.hpp>
#include <mockturtle/algorithms/cut_rewriting.hpp>
#include <mockturtle/algorithms/functional_reduction.hpp>
#include <mockturtle/algorithms/aig_resub.hpp>
#include <mockturtle/algorithms/node_resynthesis/dsd.hpp>
#include <mockturtle/algorithms/node_resynthesis/sop_factoring.hpp>
#include <mockturtle/algorithms/node_resynthesis/xag_npn.hpp>
#include <mockturtle/algorithms/refactoring.hpp>
#include <mockturtle/algorithms/resubstitution.hpp>
#include <mockturtle/algorithms/rewrite.hpp>
#include <mockturtle/algorithms/sim_resub.hpp>
#include <mockturtle/algorithms/xag_balancing.hpp>
#include <mockturtle/networks/xag.hpp>
#include <mockturtle/utils/tech_library.hpp>
#include <mockturtle/io/aiger_reader.hpp>
#include <mockturtle/io/write_aiger.hpp>
#include <mockturtle/networks/aig.hpp>
#include <mockturtle/views/depth_view.hpp>

using namespace mockturtle;

static resubstitution_params resub_params()
{
  resubstitution_params ps;
  ps.max_pis = 8u;
  ps.max_divisors = 150u;
  ps.max_inserts = 2u;
  return ps;
}

static aig_network to_aig( xag_network const& x )
{
  return cleanup_dangling<xag_network, aig_network>( x );
}

int main( int argc, char** argv )
{
  if ( argc != 4 )
  {
    std::fprintf( stderr, "usage: mockturtle-driver <pass> <in.aig> <out.aig>\n" );
    return 1;
  }
  const std::string pass = argv[1];
  aig_network aig;
  if ( lorina::read_aiger( argv[2], aiger_reader( aig ) ) != lorina::return_code::success )
  {
    std::fprintf( stderr, "cannot read %s\n", argv[2] );
    return 1;
  }
  if ( aig.num_cis() != aig.num_pis() )
  {
    std::fprintf( stderr, "%s has latches; the oracle runs combinational AIGs only\n", argv[2] );
    return 1;
  }
  aig_network out;
  if ( pass == "balance" )
  {
    aig_balance( aig );
    out = cleanup_dangling( aig );
  }
  else if ( pass == "sop-balance" )
  {
    sop_rebalancing<aig_network> fn;
    balancing_params ps;
    ps.cut_enumeration_ps.cut_size = 4u;
    out = cleanup_dangling( balancing( aig, { fn }, ps ) );
  }
  else if ( pass == "xag-balance" || pass == "cut-rewrite-xag-npn" || pass == "rewrite-exact" ||
            pass == "refactor-sop" || pass == "refactor-dsd" )
  {
    xag_network xag = cleanup_dangling<aig_network, xag_network>( aig );
    if ( pass == "xag-balance" )
    {
      xag_balance( xag );
    }
    else if ( pass == "cut-rewrite-xag-npn" )
    {
      xag_npn_resynthesis<xag_network> resyn;
      cut_rewriting_params ps;
      ps.cut_enumeration_ps.cut_size = 4u;
      xag = cut_rewriting( xag, resyn, ps );
    }
    else if ( pass == "rewrite-exact" )
    {
      xag_npn_resynthesis<xag_network, xag_network, xag_npn_db_kind::xag_complete> resyn;
      exact_library<xag_network> lib( resyn );
      rewrite_params ps;
      rewrite( xag, lib, ps );
    }
    else if ( pass == "refactor-sop" )
    {
      sop_factoring<xag_network> resyn;
      refactoring_params ps;
      ps.max_pis = 10u;
      refactoring( xag, resyn, ps );
    }
    else
    {
      sop_factoring<xag_network> fallback;
      dsd_resynthesis<xag_network, decltype( fallback )> resyn( fallback );
      refactoring_params ps;
      ps.max_pis = 10u;
      refactoring( xag, resyn, ps );
    }
    out = to_aig( cleanup_dangling( xag ) );
  }
  else if ( pass == "sim-resub" )
  {
    auto ps = resub_params();
    sim_resubstitution( aig, ps );
    out = cleanup_dangling( aig );
  }
  else if ( pass == "aig-resub" )
  {
    auto ps = resub_params();
    aig_resubstitution( aig, ps );
    out = cleanup_dangling( aig );
  }
  else if ( pass == "functional-reduction" )
  {
    functional_reduction( aig );
    out = cleanup_dangling( aig );
  }
  else
  {
    std::fprintf( stderr,
                  "unknown pass `%s` (balance, sop-balance, xag-balance, cut-rewrite-xag-npn, "
                  "rewrite-exact, refactor-sop, refactor-dsd, sim-resub, aig-resub, "
                  "functional-reduction)\n",
                  pass.c_str() );
    return 1;
  }
  std::ofstream os( argv[3], std::ofstream::out | std::ofstream::binary );
  if ( os )
  {
    write_aiger( out, os );
    os.flush();
  }
  if ( !os )
  {
    std::fprintf( stderr, "cannot write %s\n", argv[3] );
    return 1;
  }
  depth_view d{ out };
  std::printf( "{\"pass\":\"%s\",\"ands\":%u,\"levels\":%u}\n", pass.c_str(),
               static_cast<unsigned>( out.num_gates() ), static_cast<unsigned>( d.depth() ) );
  return 0;
}
