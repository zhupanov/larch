//! The panel's contract, the shipped assignments and what a table may say.

#[cfg(test)]
mod role_tests {
    use super::super::{
        call::{CallId, Duty},
        panel::*,
        subject::{Assignment, Party, Place, Unit},
    };
    use crate::{
        VendorProgram,
        implement_epic::cost::prices::{Billing, PANEL, PriceTable},
    };

    /// The reviewers of contracts 4 to 7, 13, 17 and 18 of #10465.
    const PANELS: [&str; 16] = [
        "child-generic generic propose,negotiate,check - codex gpt-6.3-astra high",
        "child-proposer generic propose - claude claude-sonnet-5-6 high",
        "child-generic-alternate generic propose,negotiate,check child-generic cursor gpt-6.3-astra-medium -",
        "child-generic-substitute generic propose,negotiate,check child-generic claude claude-opus-5-6 medium",
        "child-peer generic negotiate - claude claude-opus-5-6 medium",
        "child-peer-substitute generic negotiate child-peer claude claude-sonnet-5-6 high",
        "epic-generic generic propose,negotiate,check - codex gpt-6.3-astra high",
        "epic-requirements requirements propose - claude claude-sonnet-5-6 high",
        "epic-data data propose - claude claude-sonnet-5-6 high",
        "epic-state state propose - claude claude-sonnet-5-6 high",
        "epic-security security propose - claude claude-sonnet-5-6 high",
        "epic-tests tests propose - claude claude-sonnet-5-6 high",
        "epic-peer generic negotiate,check - claude claude-opus-5-6 medium",
        "epic-generic-alternate generic propose,negotiate,check epic-generic cursor gpt-6.3-astra-medium -",
        "epic-generic-substitute generic propose,negotiate,check epic-generic claude claude-opus-5-6 medium",
        "epic-peer-substitute generic negotiate epic-peer claude claude-sonnet-5-6 high",
    ];

    fn party(id: &str) -> Party {
        Party::new(id).expect("an id")
    }

    fn shipped() -> Panel {
        Panel::shipped().expect("the shipped panel.tsv")
    }

    fn ids<'a>(reviewers: impl IntoIterator<Item = &'a Reviewer>) -> Vec<&'static str> {
        reviewers.into_iter().map(|one| one.role.id).collect()
    }

    /// The shipped table with the row of `id` given to `change`.
    fn with(id: &str, change: impl Fn(&str) -> String) -> Result<Panel, String> {
        let row = format!("{id}\t");
        let text: String = SHIPPED
            .lines()
            .map(|line| {
                if line.starts_with(&row) {
                    change(line)
                } else {
                    format!("{line}\n")
                }
            })
            .collect();
        assert_ne!(text, SHIPPED);
        Panel::parse(&text)
    }

    /// Probes of every setup, those that `down` picks out.
    fn probes(panel: &Panel, down: impl Fn(&Setup) -> bool) -> Vec<SetupProbe> {
        panel
            .setups()
            .into_iter()
            .map(|setup| SetupProbe {
                unavailable: down(&setup).then(|| "gone".to_owned()),
                billing: match setup.cli {
                    VendorProgram::Codex => Billing::Subscription,
                    _ => Billing::Metered,
                },
                setup,
            })
            .collect()
    }

    #[test]
    fn the_shipped_table_gives_the_panels_of_the_contract() {
        let rows: Vec<String> = SHIPPED
            .lines()
            .filter(|line| !line.starts_with('#'))
            .skip(1)
            .map(|line| line.replace('\t', " "))
            .collect();
        let (reviewers, hosted) = rows.split_at(PANELS.len());
        assert_eq!(reviewers, PANELS);
        assert_eq!(
            hosted,
            [
                "loop-driver - - - claude claude-opus-5-6 -",
                "session-agent - - - claude claude-opus-5-6 medium",
                "step-owner - - - claude claude-opus-5-6 medium",
                "skill-agent - - - claude claude-opus-5-6 -",
            ]
        );
        let panel = shipped();
        assert_eq!(
            ids(panel.finders(Level::Child)),
            ["child-generic", "child-proposer"]
        );
        assert_eq!(
            ids(panel.finders(Level::Epic)),
            [
                "epic-generic",
                "epic-requirements",
                "epic-data",
                "epic-state",
                "epic-security",
                "epic-tests"
            ]
        );
        let that =
            |holds: fn(&Role) -> bool| ids(panel.reviewers().iter().filter(|one| holds(&one.role)));
        assert_eq!(
            that(|role| role.may(Right::Negotiate)),
            [
                "child-generic",
                "child-generic-alternate",
                "child-generic-substitute",
                "child-peer",
                "child-peer-substitute",
                "epic-generic",
                "epic-peer",
                "epic-generic-alternate",
                "epic-generic-substitute",
                "epic-peer-substitute"
            ]
        );
        assert_eq!(
            that(|role| role.may(Right::Check)),
            [
                "child-generic",
                "child-generic-alternate",
                "child-generic-substitute",
                "epic-generic",
                "epic-peer",
                "epic-generic-alternate",
                "epic-generic-substitute"
            ]
        );
        assert_eq!(
            that(Role::answers_for_rules),
            [
                "child-generic",
                "child-generic-alternate",
                "child-generic-substitute",
                "epic-generic",
                "epic-generic-alternate",
                "epic-generic-substitute"
            ]
        );
        assert_eq!(
            ROLES
                .map(|role| role.specialty)
                .into_iter()
                .flatten()
                .collect::<Vec<_>>(),
            Specialty::ALL
        );
        for role in ROLES {
            let id = party(role.id);
            let substitutes = ids(panel.substitutes(&id));
            let want: &[&str] = match role.id {
                "child-generic" => &["child-generic-alternate", "child-generic-substitute"],
                "child-peer" => &["child-peer-substitute"],
                "epic-generic" => &["epic-generic-alternate", "epic-generic-substitute"],
                "epic-peer" => &["epic-peer-substitute"],
                _ => &[],
            };
            assert_eq!(substitutes, want, "{}", role.id);
        }
    }

    #[test]
    fn a_table_that_breaks_the_contract_names_the_row() {
        let replaced = |id: &str, from: &str, to: &str| {
            with(id, |line| format!("{}\n", line.replace(from, to)))
        };
        for (found, why) in [
            (
                replaced("epic-data", "\tdata\t", "\tspeed\t"),
                "line 16: epic-data: its specialty is `data`, not `speed`",
            ),
            (
                replaced("child-proposer", "\tgeneric\t", "\tdata\t"),
                "line 9: child-proposer: its specialty is `generic`, not `data`",
            ),
            (
                replaced("child-proposer", "child-proposer", "child-data"),
                "line 9: `child-data` is no reviewer of the panel",
            ),
            (
                replaced("epic-state", "\tpropose\t", "\tpropose,negotiate\t"),
                "line 17: epic-state: its rights are `propose`, not `propose,negotiate`",
            ),
            (
                replaced(
                    "epic-peer-substitute",
                    "\tnegotiate\t",
                    "\tnegotiate,check\t",
                ),
                "line 23: epic-peer-substitute: its rights are `negotiate`, not `negotiate,check`",
            ),
            (
                replaced(
                    "child-generic-substitute",
                    "\tchild-generic\t",
                    "\tchild-proposer\t",
                ),
                "line 11: child-generic-substitute: it covers `child-generic`, not `child-proposer`",
            ),
            (
                replaced("epic-peer", "\tclaude\t", "\topus\t"),
                "line 20: epic-peer: `opus` is no CLI (claude, codex, cursor)",
            ),
            (
                replaced("epic-peer", "claude-opus-5-6", "claude-opus-5-6-fast"),
                "line 20: epic-peer: `claude-opus-5-6-fast` is a dearer -fast mode; name the model itself",
            ),
            (
                replaced("epic-peer", "\tmedium", "\t"),
                "line 20: epic-peer: a field is empty",
            ),
            (
                with("epic-tests", |line| format!("{line}\n{line}\n")),
                "line 20: epic-tests is assigned twice",
            ),
            (
                with("epic-tests", |_| String::new()),
                "no row assigns epic-tests",
            ),
            // An extra reviewer with a voice.
            (
                with("epic-peer", |line| {
                    format!(
                        "{line}\n{}\n",
                        line.replace("epic-peer", "epic-second-peer")
                    )
                }),
                "line 21: `epic-second-peer` is no reviewer of the panel",
            ),
        ] {
            assert_eq!(found, Err(why.to_owned()));
        }
    }

    /// #9558: the host's own agents have rows too, and each its own launch.
    #[test]
    fn a_role_of_the_host_is_launched_by_its_own_row() {
        let launch = |panel: &Panel, role| panel.hosted(role).expect("a row").launch_lines();
        let was = shipped();
        assert_eq!(
            launch(&was, HostRole::Session),
            [
                "agent-type larch:epic-session",
                "model opus",
                "effort medium"
            ]
        );
        assert_eq!(
            launch(&was, HostRole::Skill),
            ["agent-type general-purpose", "model opus"]
        );
        let row = |line: &str| {
            let line = line.replace("claude-opus-5-6", "claude-sonnet-5-6");
            format!("{}\n", line.replace("medium", "high"))
        };
        let is = with("step-owner", row).expect("another assignment");
        assert_eq!(
            launch(&is, HostRole::Owner),
            [
                "agent-type larch:epic-child-owner",
                "model sonnet",
                "effort high"
            ]
        );
        for role in [HostRole::Session, HostRole::Skill, HostRole::LoopDriver] {
            assert_eq!(launch(&is, role), launch(&was, role), "{role:?}");
        }
        assert_eq!(is.reviewers(), was.reviewers());
        let opus = was.hosted(HostRole::Owner).expect("a row");
        for (seen, same) in [
            ("claude-opus-5-6", true),
            ("claude-opus-5-6[1m]", true),
            ("claude-opus-5-6-20261101", true),
            ("claude-opus-5-5", false),
            ("claude-opus-5-65", false),
            ("claude-opus-5-6-fast", false),
        ] {
            assert_eq!(opus.runs_on(seen), same, "{seen}");
        }
        for (change, why) in [
            (("\t-\tclaude", "\tpropose\tclaude"), "it is no reviewer"),
            (("\tclaude\t", "\tcodex\t"), "the host runs it"),
            (("claude-opus-5-6", "opus"), "the host runs it"),
        ] {
            let found = with("step-owner", |line| {
                format!("{}\n", line.replacen(change.0, change.1, 1))
            });
            assert!(found.is_err_and(|error| error.contains(why)), "{change:?}");
        }
        let found = with("step-owner", |_| String::new());
        assert_eq!(found, Err("no row assigns step-owner".to_owned()));
    }

    #[test]
    fn a_new_assignment_changes_its_own_row_alone() {
        let low = with("child-generic", |line| {
            format!("{}\n", line.replace("high", "low"))
        })
        .expect("another effort");
        let changed: Vec<(Reviewer, Reviewer)> = shipped()
            .reviewers()
            .iter()
            .cloned()
            .zip(low.reviewers().iter().cloned())
            .filter(|(was, is)| was != is)
            .collect();
        let [(was, is)] = &changed[..] else {
            panic!("{changed:?}");
        };
        assert_eq!((was.role, is.role.id), (is.role, "child-generic"));
        assert_eq!(is.setup.to_string(), "codex gpt-6.3-astra low");
        // The same model at two efforts is two setups.
        assert_eq!(low.setups().len(), shipped().setups().len() + 1);
    }

    #[test]
    fn one_probe_answers_for_every_reviewer_on_its_setup() {
        let panel = shipped();
        let setups: Vec<String> = panel.setups().iter().map(ToString::to_string).collect();
        assert_eq!(
            setups,
            [
                "codex gpt-6.3-astra high",
                "claude claude-sonnet-5-6 high",
                "cursor gpt-6.3-astra-medium -",
                "claude claude-opus-5-6 medium"
            ]
        );
        let sonnet = |setup: &Setup| setup.model.contains("sonnet");
        let down = panel.admit(&probes(&panel, sonnet), true).expect("goes on");
        let out: Vec<&str> = down.iter().map(|(id, _)| *id).collect();
        let on_sonnet = |one: &&Reviewer| sonnet(&one.setup);
        assert_eq!(out, ids(panel.reviewers().iter().filter(on_sonnet)));
        for id in [
            "child-proposer",
            "epic-requirements",
            "epic-data",
            "epic-state",
            "epic-security",
            "epic-tests",
        ] {
            assert!(out.contains(&id), "{id}");
        }
        assert_eq!(
            panel.admit(&probes(&panel, |_| false), true),
            Ok(Vec::new())
        );
    }

    #[test]
    fn a_new_loop_needs_an_independent_reviewer() {
        let panel = shipped();
        let astra = |setup: &Setup| setup.cli == VendorProgram::Codex;
        panel
            .admit(&probes(&panel, astra), true)
            .expect("another one stands in");
        let but_cursor = |setup: &Setup| setup.cli != VendorProgram::Cursor;
        panel
            .admit(&probes(&panel, but_cursor), true)
            .expect("the alternate stands in");
        let frontier = |setup: &Setup| !setup.model.contains("sonnet");
        let why = panel
            .admit(&probes(&panel, frontier), true)
            .expect_err("nobody to negotiate with");
        assert_eq!(
            why,
            "no independent reviewer can be called: child-generic gone; child-generic-alternate gone; child-generic-substitute gone"
        );
        panel
            .admit(&probes(&panel, frontier), false)
            .expect("a loop under way");
        // An answer that is missing is no good answer.
        panel.admit(&[], true).expect_err("not probed");
    }

    #[test]
    fn every_assignment_has_a_price() {
        let (panel, prices) = (shipped(), PriceTable::shipped_panel().expect("prices"));
        for billing in [Billing::Metered, Billing::Subscription] {
            let mut probes = probes(&panel, |_| true);
            for probe in &mut probes {
                if probe.setup.cli != VendorProgram::Claude {
                    probe.billing = billing;
                }
            }
            assert_eq!(panel.check_priced(&probes, &prices), Ok(()));
        }
        let rows: Vec<&str> = PANEL
            .lines()
            .filter(|line| !line.starts_with("claude-opus-5-6\t"))
            .collect();
        let without = PriceTable::parse(&rows.join("\n")).expect("prices");
        let why = panel
            .check_priced(&probes(&panel, |_| false), &without)
            .expect_err("Opus has no price");
        for id in [
            "child-generic-substitute",
            "child-peer",
            "epic-peer",
            "epic-generic-substitute",
        ] {
            assert!(
                why.contains(&format!("{id}: model claude-opus-5-6 (metered)")),
                "{why}"
            );
        }
        assert!(!why.contains("epic-data"), "{why}");
    }

    /// A call goes only to a reviewer that has the right to it at that level,
    /// and a stand-in's only for the role it covers. So no proposer checks,
    /// negotiates or stands in.
    #[test]
    fn a_call_goes_to_nobody_without_the_right() {
        let panel = shipped();
        let child = Unit::Child {
            step: "7b".to_owned(),
        };
        let asked = |by: &str, stands_for: Option<&str>, duty, unit: &Unit| {
            let call = CallId {
                place: Place {
                    subject: "acme/widgets#7".to_owned(),
                    unit: unit.clone(),
                    round: 2,
                },
                reviewer: party(by),
                stands_for: stands_for.map(party),
                assignment: Assignment::new("whole").expect("assignment"),
                duty,
                part: 1,
                attempt: 1,
            };
            panel.asked(&call).map(|one| one.role.id)
        };
        let generic = "child-generic";
        let substitute = "child-generic-substitute";
        for duty in [Duty::Search, Duty::Position, Duty::Discuss, Duty::Check] {
            assert_eq!(asked(generic, None, duty, &child), Ok(generic));
            assert_eq!(
                asked(substitute, Some(generic), duty, &child),
                Ok(substitute)
            );
        }
        let checkers = |unit: &Unit| -> Vec<&str> {
            let first = ROLES.iter().filter(|role| role.covers.is_none());
            first
                .filter_map(|role| asked(role.id, None, Duty::Check, unit).ok())
                .collect()
        };
        assert_eq!(checkers(&child), [generic]);
        let epic = Unit::Epic { cycle: 1 };
        assert_eq!(checkers(&epic), ["epic-generic", "epic-peer"]);
        assert!(asked("child-proposer", None, Duty::Search, &child).is_ok());
        for duty in [Duty::Position, Duty::Discuss] {
            assert!(asked("child-peer", None, duty, &child).is_ok());
        }
        for duty in [Duty::Search, Duty::Check] {
            assert!(asked("child-peer", None, duty, &child).is_err());
        }
        for (by, stands_for) in [
            ("child-proposer", None),
            ("child-proposer", Some(generic)),
            (substitute, None),
            (substitute, Some("child-proposer")),
            (generic, Some("child-proposer")),
            ("epic-generic", None),
            ("nobody", None),
        ] {
            assert!(asked(by, stands_for, Duty::Check, &child).is_err(), "{by}");
        }
        let role = |id: &str| panel.reviewer(&party(id)).map(|one| one.role);
        assert!(role(substitute).expect("a role").answers_for_rules());
    }
}
