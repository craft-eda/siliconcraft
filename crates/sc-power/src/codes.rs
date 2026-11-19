//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// The share of nets whose activity is a default.
pub const DEFAULTED: Code = Code::note("PWR0001");
/// A cell output has no logic function.
pub const NO_FUNCTION: Code = Code::warning("PWR0002");
/// A cell function has more variables than the method evaluates.
pub const TOO_MANY_VARS: Code = Code::warning("PWR0003");
/// The activities of a component of nets with register feedback did not settle.
pub const NOT_SETTLED: Code = Code::warning("PWR0004");
/// Nets on a combinational loop.
pub const LOOP: Code = Code::warning("PWR0005");
/// No clock is defined, so the default input density is 0.
pub const NO_CLOCK: Code = Code::note("PWR0006");
/// A clock has no period.
pub const CLOCK_PERIOD: Code = Code::warning("PWR0007");
/// Cell inputs are not connected.
pub const UNCONNECTED: Code = Code::note("PWR0008");
/// A user activity is not valid.
pub const BAD_ACTIVITY: Code = Code::error("PWR0009");
/// A user activity names a net the design does not have.
pub const UNKNOWN_NET: Code = Code::error("PWR0010");
/// The design has no library set.
pub const NO_LIBRARY: Code = Code::error("PWR0011");
/// The design has more cell inputs than the arc tables hold.
pub const TOO_MANY_INPUTS: Code = Code::error("PWR0012");
/// A register or latch has no next-state or clock function.
pub const NO_SEQ_FUNCTION: Code = Code::warning("PWR0013");
/// A clock gate takes the default activity on its test enable.
pub const TEST_DEFAULT: Code = Code::note("PWR0014");
/// A clock has no duty in its waveform.
pub const CLOCK_DUTY: Code = Code::note("PWR0015");
/// Two clocks have their source on one net.
pub const CLOCK_SHARED: Code = Code::note("PWR0016");

/// A user activity names a net twice.
pub const DUPLICATE_NET: Code = Code::error("PWR0028");

/// The run takes one uniform activity for every net.
pub const UNIFORM: Code = Code::note("PWR0029");
/// The uniform activity has a value that is not valid.
pub const BAD_UNIFORM: Code = Code::error("PWR0030");

/// A library has no `nom_voltage`, so the switching power has no supply voltage.
pub const NO_VOLTAGE: Code = Code::error("PWR0017");
/// A cell has leakage states that no group covers and no cell leakage value.
pub const NO_LEAKAGE: Code = Code::note("PWR0018");
/// An output pin has an internal power group without `related_pin`.
pub const NO_RELATED_PIN: Code = Code::note("PWR0019");
// `PWR0020` (an internal power group has the table of one edge only) is retired and never
// reused: the build reports such a group once (`LB0123`), and the power analysis takes the
// energy of the missing edge as 0.
/// An output edge has no slew at the related pin.
pub const NO_SLEW: Code = Code::note("PWR0021");
/// A condition of a power group has more variables than the method evaluates.
pub const CONDITION_TOO_LARGE: Code = Code::note("PWR0022");
/// A condition of a power group reads a state variable of the cell.
pub const STATE_VARIABLE: Code = Code::note("PWR0023");
/// Instances of cells without Liberty data are left out of the power.
pub const NO_LIBERTY: Code = Code::note("PWR0025");
/// A condition of a power group reads an input pin the design does not connect.
pub const UNCONNECTED_PIN: Code = Code::note("PWR0026");
/// A pin of the clock network has no clock times, so its slew is 0.
pub const NO_CLOCK_TIMES: Code = Code::note("PWR0027");
/// A register has an asynchronous clear or preset on a net that takes the default activity.
pub const ASYNC_DEFAULT: Code = Code::note("PWR0024");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: DEFAULTED,
        summary: "Share of nets with a default activity",
        explanation: "Reports how many nets took the default activity of an input port (the \
                      knobs `power.input_activity` and `power.input_duty`) because nothing \
                      else sets their activity: input ports without a user value, undriven \
                      nets, the outputs of cells the method cannot evaluate, the outputs of \
                      registers that never change (the next state equals the stored state \
                      for every input: no stationary probability exists, so the output takes \
                      the probability `power.input_duty` and the density 0) and the nets \
                      behind a combinational loop. The message gives the count, the share of \
                      all nets and the number of nets of each source (default, clock, \
                      propagated, user, uniform, constant). Severity: note.",
    },
    CodeInfo {
        code: NO_FUNCTION,
        summary: "Cell output without a logic function",
        explanation: "The Liberty cell has an output pin without a `function` that is not a \
                      constant tie output, so its activity cannot be derived from its inputs. \
                      The net takes the default activity of an input port. The message names \
                      the first cell and the number of nets. Severity: warning.",
    },
    CodeInfo {
        code: TOO_MANY_VARS,
        summary: "Cell function too large for the activity method",
        explanation: "The logic function of a cell output, or the next-state or clock function \
                      of a register or latch, has more variables than the method evaluates \
                      exactly (12). The probability and the transition density need the \
                      function as a truth table, which grows with 2 to the power of the \
                      variables. The net takes the default activity of an input port. The \
                      message gives the count, the first cell and the function. \
                      Severity: warning.",
    },
    CodeInfo {
        code: NOT_SETTLED,
        summary: "Register activities did not settle",
        explanation: "The probabilities and densities of the nets of a component with \
                      register feedback still changed after `power.max_passes` sweeps, and \
                      the estimate of the distance to the fixed point of one of its nets (its \
                      last change times r / (1 - r), with r the larger of the last two ratios \
                      of its consecutive changes) is above the tolerance. The last sweep is \
                      kept. The message gives the number of \
                      components that did not settle and, for the worst, its size in nets, its \
                      estimated error and its sweeps. Severity: warning.",
    },
    CodeInfo {
        code: LOOP,
        summary: "Nets on a combinational loop",
        explanation: "Nets that lie on a combinational loop, or behind one, have no order in \
                      which their activity can be derived. They take the default activity of \
                      an input port. The message gives the count. Severity: warning.",
    },
    CodeInfo {
        code: NO_CLOCK,
        summary: "No clock for the default input activity",
        explanation: "The default input activity is given in transitions per clock cycle, and \
                      the constraints define no clock, so there is no period to turn it into a \
                      density. The default input density is 0. Severity: note.",
    },
    CodeInfo {
        code: CLOCK_PERIOD,
        summary: "Clock without a period",
        explanation: "A clock has no finite period, so the toggle rate of its nets cannot be \
                      derived. Its source net is treated as a net without a clock. The message \
                      names the clock. Severity: warning.",
    },
    CodeInfo {
        code: UNCONNECTED,
        summary: "Cell inputs not connected",
        explanation: "Inputs of cells that a function reads are not connected to a net. They \
                      take the probability 0.5 and the density 0. The message gives the \
                      count. Severity: note.",
    },
    CodeInfo {
        code: BAD_ACTIVITY,
        summary: "Activity value not valid",
        explanation: "A user activity has a density that is negative or not finite, or a \
                      probability outside 0 to 1. The message names the net and the value. \
                      Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_NET,
        summary: "Activity for an unknown net",
        explanation: "A user activity names a net that is not a net of the flat design below \
                      the top module. The message gives the net identifier. Severity: error.",
    },
    CodeInfo {
        code: UNIFORM,
        summary: "Uniform activity in use",
        explanation: "The run takes one density and one probability for every net, with no \
                      propagation through the cells: a uniform activity. Nets of the clock \
                      network keep the activity of the fastest clock that reaches them, a \
                      net that is a constant stays one, and a net with a user value keeps \
                      it. The message gives the density, the probability and the number of \
                      nets whose source is the uniform activity. Severity: note.",
    },
    CodeInfo {
        code: BAD_UNIFORM,
        summary: "Uniform activity not valid",
        explanation: "The uniform activity has a density that is negative or not finite, or a \
                      probability outside 0 to 1. The message gives the values. A value of \
                      one net of `activity` is `PWR0009`. Severity: error.",
    },
    CodeInfo {
        code: DUPLICATE_NET,
        summary: "Activity given twice for one net",
        explanation: "Two entries of the user activities name the same net, so there are two \
                      values for it and the run does not choose between them. The message \
                      gives the name of the net. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "No library set",
        explanation: "The design has no library set, so the logic functions of its cells are \
                      unknown and no activity can be derived. Load the libraries first. \
                      Severity: error.",
    },
    CodeInfo {
        code: TOO_MANY_INPUTS,
        summary: "Too many cell inputs",
        explanation: "The reads of all cells of the design, which give the order of the \
                      evaluation, are more than the 32-bit offsets of the arc tables hold \
                      (4294967295). Split the design. Severity: error.",
    },
    CodeInfo {
        code: NO_SEQ_FUNCTION,
        summary: "Register without a usable function",
        explanation: "A register or latch cell has no `next_state` or no `clocked_on` \
                      function, so its output cannot be derived. The output nets take the \
                      default activity of an input port. The message gives the count, the \
                      first cell and the missing function. A function with too many variables \
                      is `PWR0003`. Severity: warning.",
    },
    CodeInfo {
        code: TEST_DEFAULT,
        summary: "Clock gate with a default test enable",
        explanation: "The test enable of an integrated clock gate is an input that takes the \
                      default activity, with the probability `power.input_duty`, and the \
                      gated clock runs whenever the enable or the test enable is 1, so it \
                      runs at least that often whatever the enable is. Give the test enable a \
                      user activity or a constant. The message gives the number of gates and \
                      the first cell. Severity: note.",
    },
    CodeInfo {
        code: CLOCK_DUTY,
        summary: "Clock waveform without a duty",
        explanation: "The waveform of a clock has fewer than two edges, or its first two \
                      edges are a whole period apart, so no duty can be derived from it. The \
                      clock takes the duty 0.5. The message names the clock. \
                      Severity: note.",
    },
    CodeInfo {
        code: CLOCK_SHARED,
        summary: "Two clocks on one source net",
        explanation: "Two clocks have their source on the same net. The net has the \
                      activity of the first clock. The message names both. Severity: note.",
    },
    CodeInfo {
        code: NO_VOLTAGE,
        summary: "Library without a supply voltage",
        explanation: "A library of a cell of the design has no `nom_voltage`, so the \
                      switching power, which is half the capacitance times the square of the \
                      supply voltage times the density, has no voltage to use. None is \
                      assumed. The message names the library. Severity: error.",
    },
    CodeInfo {
        code: NO_LEAKAGE,
        summary: "Leakage states without a value",
        explanation: "A cell has states that no `leakage_power` group covers and has neither \
                      a `cell_leakage_power` nor a library `default_cell_leakage_power` (or, \
                      with no group at all, no leakage data), so those states take 0 nW, the \
                      published default of the attribute (Liberty User Guide Volume 1, \
                      R-2020.09, p304 and p307). The message gives the number of evaluations \
                      and the first cell. Severity: note.",
    },
    CodeInfo {
        code: NO_RELATED_PIN,
        summary: "Output power group without related pin",
        explanation: "An `internal_power` group on an output pin has no `related_pin`, so \
                      no input slew belongs to it. It is counted once per transition of the \
                      output, times the probability of its `when` condition, at the input \
                      slew 0. The message gives the number of evaluations and the first \
                      cell. Severity: note.",
    },
    CodeInfo {
        code: NO_SLEW,
        summary: "Output edge without a slew",
        explanation: "The related pin of an internal power group has no slew for the edge \
                      that causes an output edge, neither from the timer nor from the \
                      design-rule check (which gives a slew to a pin that no launch reaches, \
                      such as the sink of an input with no input delay), for example a pin on \
                      a constant net. The edge is left out of the mean of the energy. A pair \
                      of group and related pin with no slew at either edge is left out of \
                      the shares of the output transitions, and the other pairs of its supply \
                      pin take them. The message gives the number of edges and the first \
                      cell. Severity: note.",
    },
    CodeInfo {
        code: CONDITION_TOO_LARGE,
        summary: "Power condition too large",
        explanation: "The `when` conditions of a cell or pin, with the function of the pin and \
                      after the output pins in them are replaced by their functions, name more \
                      than 12 variables, which the method does not evaluate. The leakage takes \
                      the cell value. The output transitions are shared between the related \
                      pins by their densities, each with the condition probability 1, and \
                      the sense of each related pin (negative unate or not) is kept. The \
                      message gives the number of evaluations and the first cell. \
                      Severity: note.",
    },
    CodeInfo {
        code: STATE_VARIABLE,
        summary: "Power condition reads a state no output pin carries",
        explanation: "A `when` condition or the function of a pin reads the internal state \
                      of a register or latch, whose probability is that of the net of an \
                      output pin whose function is the state (or its complement), with or \
                      without a net. The cell has no such output pin, so the state is taken \
                      as 0.5. The message gives the number of uses and the first cell. \
                      Severity: note.",
    },
    CodeInfo {
        code: NO_LIBERTY,
        summary: "Cells without Liberty data are left out",
        explanation: "Instances of cells that have no Liberty cell (fill and tap cells, made \
                      from the LEF alone) have no power data. They are left out of every group \
                      and of the voltage check. The message gives the number of instances and \
                      the first cell. Severity: note.",
    },
    CodeInfo {
        code: UNCONNECTED_PIN,
        summary: "Power condition reads an unconnected input",
        explanation: "A `when` condition (or the function of a pin) reads an input pin that \
                      the design does not connect, so no net gives its probability. It is \
                      taken as 0.5. The message gives the number of uses and the first cell. \
                      Severity: note.",
    },
    CodeInfo {
        code: NO_CLOCK_TIMES,
        summary: "Clock pins without clock times",
        explanation: "The related pin of an internal power group, or an input pin with \
                      internal power, is a pin of the clock network that has no propagated \
                      clock (a pin of an ideal clock), so the timer has no clock slew for it. \
                      The slew 0 is used, as the timer does for the clock-to-output arcs. A \
                      propagated clock gives its own slews. The message gives the number of \
                      uses and the first cell. Severity: note.",
    },
    CodeInfo {
        code: ASYNC_DEFAULT,
        summary: "Register with a default asynchronous control",
        explanation: "The asynchronous clear or preset of a register is an input that takes \
                      the default activity. The activity of the register output follows its \
                      clock and data and does not model the asynchronous control, as in the \
                      published methods: a reset that is released stays so, the usual case. \
                      Give the control a user activity or a constant to make the choice \
                      explicit. The message gives the number of registers and the first \
                      cell. Severity: note.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn power_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let s = c.code.as_str();
            assert!(c.code.is_valid(), "{s}");
            assert!(s.starts_with("PWR"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            let sev = format!("{:?}", c.severity()).to_lowercase();
            let want = format!("Severity: {sev}.");
            assert!(c.explanation.ends_with(&want), "{s}");
        }
        // PWR0001 to PWR0030 with no gap, except the retired `PWR0020`.
        assert_eq!(CODES.len(), 29);
        for n in (1..=30).filter(|&n| n != 20) {
            assert!(
                seen.contains(&format!("PWR{n:04}")),
                "PWR{n:04} not registered"
            );
        }
        assert!(!seen.contains("PWR0020"), "PWR0020 is retired");
    }
}
