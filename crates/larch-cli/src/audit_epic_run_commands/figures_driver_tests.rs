//! *The driver* of `audit-epic-run figures` cut to a session (#9230). Its
//! golden files are in `figures_tests`.

#[cfg(test)]
mod audit_epic_run_driver_tests {
    use super::super::{
        figures_tests::audit_epic_run_figures_tests::{
            DRIVER, PROTOCOL_1, args, of_sessions, on_each_forge, printed,
        },
        read_tests::audit_epic_run_read_tests::World,
    };

    /// `DRIVER`'s sessions, by their numbers in the loop. The second recorded
    /// anomalies alone.
    const ONE: &str = "20260201T080000Z-00a1";
    const TWO: &str = "20260202T080000Z-00b2";
    const SEVEN: &str = "20260205T080000Z-00f7";
    const NINE: &str = "20260206T080000Z-00a9";

    /// The key and the values of each row under the heading `table`.
    fn rows(world: &World, table: &str) -> Vec<(String, Vec<String>)> {
        let mut rows: Vec<(String, Vec<String>)> = Vec::new();
        for line in world.file("figures.tsv").lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields[0] != table {
                continue;
            }
            if rows.last().is_none_or(|(key, _)| key != fields[1]) {
                rows.push((fields[1].to_owned(), Vec::new()));
            }
            let (_, values) = rows.last_mut().expect("a row");
            values.push(fields[3].to_owned());
        }
        rows
    }

    /// The values of the rows under `table`, for the figures of `session`.
    fn cut(world: &World, session: &str, table: &str) -> Vec<Vec<String>> {
        printed(&of_sessions(world, session));
        rows(world, table).into_iter().map(|row| row.1).collect()
    }

    #[test]
    fn a_selected_session_shows_what_was_asked_in_it_whichever_step_logged_it() {
        on_each_forge(DRIVER, |world| {
            // None of its agents was charged to s1, whose log has the question.
            assert_eq!(
                cut(world, SEVEN, "Questions"),
                [[
                    "q1",
                    "2026-02-05T09:00:00Z",
                    "-",
                    "-",
                    "s1",
                    "And the second key?",
                    "-"
                ]]
            );
            assert_eq!(cut(world, NINE, "Questions"), [[""; 0]; 0]);
            assert!(
                world
                    .file("figures.md")
                    .contains("### Questions\n\nNone asked.\n")
            );
        });
    }

    #[test]
    fn a_selected_session_shows_the_work_charged_in_it_under_the_question_that_caused_it() {
        on_each_forge(DRIVER, |world| {
            let shown: Vec<[String; 3]> = cut(world, SEVEN, "By question")
                .into_iter()
                .map(|row| [&row[0], &row[1], &row[7]].map(Clone::clone))
                .collect();
            assert_eq!(
                shown,
                [
                    [ONE, "q1", "0.50"],
                    [ONE, "q2", "0.25"],
                    [SEVEN, "q1", "0.75"]
                ]
            );
        });
    }

    #[test]
    fn a_selected_session_shows_the_gap_before_it_and_the_sessions_lost_in_it() {
        on_each_forge(DRIVER, |world| {
            let gaps = |session: &str| -> Vec<String> {
                cut(world, session, "Between sessions")
                    .into_iter()
                    .map(|row| row[0].clone())
                    .collect()
            };
            let lost = |session: &str| -> Vec<String> {
                cut(world, session, "Session numbers with no costs row")
                    .into_iter()
                    .map(|row| row[0].clone())
                    .collect()
            };
            assert_eq!(gaps(NINE), [NINE]);
            assert_eq!(lost(NINE), ["session 8 of loop 20260201T075900Z-10ad"]);
            assert_eq!(lost(TWO), [TWO]);
            assert_eq!(lost(ONE), [""; 0]);
            assert_eq!(gaps(ONE), [""; 0]);
            let first =
                "### Between sessions\n\nNone: these sessions are the first that ran the steps.\n";
            assert!(world.file("figures.md").contains(first));
        });
    }

    /// The names in *Session numbers with no costs row* of `DRIVER` with each
    /// first text of `changes` as its second, but for the session known from
    /// its anomalies.
    fn numbering(changes: &[[&str; 2]], expected: &[&str]) {
        let mut epic = DRIVER[0].to_owned();
        for [from, to] in changes {
            assert!(epic.contains(from), "{from}");
            epic = epic.replace(from, to);
        }
        on_each_forge([epic.leak(), "", ""], |world| {
            printed(&args(world));
            let names: Vec<String> = rows(world, "Session numbers with no costs row")
                .into_iter()
                .map(|row| row.0)
                .filter(|name| name != TWO)
                .collect();
            assert_eq!(names, expected);
        });
    }

    #[test]
    fn a_session_with_no_number_takes_none_of_another_loop() {
        let agent = DRIVER[0]
            .lines()
            .find(|line| line.starts_with("20260204T080000Z-00e5.5\te1\t"))
            .expect("the fifth session's agent");
        numbering(
            &[
                [&format!("{agent}\n"), ""],
                [
                    "driver-interval 20260201T075900Z-10ad - 2026-02-04T",
                    "driver-interval 20260204T075900Z-20be - 2026-02-04T",
                ],
            ],
            &[
                "session 5 of loop 20260201T075900Z-10ad",
                "session 6 of loop 20260201T075900Z-10ad",
                "session 8 of loop 20260201T075900Z-10ad",
            ],
        );
    }

    #[test]
    fn many_missing_numbers_in_a_row_are_one_row() {
        numbering(
            &[
                [
                    "20260206T080000Z-00a9.9",
                    "20260206T080000Z-00a9.4294967295",
                ],
                ["\tg1\t9\t", "\tg1\t4294967295\t"],
            ],
            &[
                "session 6 of loop 20260201T075900Z-10ad",
                "sessions 8 to 4294967294 of loop 20260201T075900Z-10ad",
            ],
        );
    }

    #[test]
    fn a_protocol_one_answer_has_no_words() {
        on_each_forge(PROTOCOL_1, |world| {
            printed(&args(world));
            let (_, row) = &rows(world, "Questions")[0];
            assert_eq!(
                row[2..],
                ["2025-12-20T08:45:00Z", "0:15:00", "-", "Which branch?", "-"]
            );
        });
    }
}
