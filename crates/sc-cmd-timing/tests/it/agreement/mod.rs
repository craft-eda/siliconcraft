//! Agreement tests: the estimates of `opt.repair_timing` against the cone trial of the timer
//! (`Timer::evaluate`) or, for a move it cannot trial, a commit and a retime.

mod bounds;
mod fixture;
mod kinds;
mod named;
mod resize;
mod side;
mod split_swap;
