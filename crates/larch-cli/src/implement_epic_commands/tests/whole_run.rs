//! Whole runs under protocol 2 (#9210) on both fake forges: a scripted
//! harness plays the loop driver, the session agent and each owner by the
//! v2 briefs' rules, through `implement-epic` verbs alone, with fake
//! `codex`, `cursor` and `claude` programs first on the run's `PATH`. Each
//! scenario is a fixed script; the coverage gate checks that every verb the
//! v2 briefs name is called by some scenario.
#[cfg(test)]
mod admission;
#[cfg(test)]
mod body_cap;
#[cfg(test)]
mod children;
#[cfg(test)]
mod coverage;
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod harness;
#[cfg(test)]
mod migrated;
#[cfg(test)]
mod panel;
#[cfg(test)]
mod plan_to_done;
#[cfg(test)]
mod play;
#[cfg(test)]
mod protocol_one;
#[cfg(test)]
mod records;
#[cfg(test)]
mod review_calls;
#[cfg(test)]
mod rounds;
#[cfg(test)]
mod scenario_a;
#[cfg(test)]
mod scenario_b;
#[cfg(test)]
mod scenario_c;
#[cfg(test)]
mod scenario_d;
#[cfg(test)]
mod scenario_e;
#[cfg(test)]
mod scenario_f;
#[cfg(test)]
mod scenario_g;
#[cfg(test)]
mod scenario_h;
#[cfg(test)]
mod served;
#[cfg(test)]
mod switch;
