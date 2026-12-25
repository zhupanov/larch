//! An owner's `deadline` file (#9776): a renewal gives time and never hides a
//! hand-back, and `deadline` names one as the watcher does.
#[cfg(test)]
mod deadlines_tests {
    use super::super::World;
    use crate::implement_epic_commands::{
        DeadlineArgs,
        binding::Pace,
        steps::deadline,
        watching::{owners, renew},
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        watch::{Deadline, Event, look},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{Duration, UNIX_EPOCH},
    };

    /// Write `text` to `path` as if at `time`.
    fn write_at(path: &Path, text: &str, time: i64) {
        fs::write(path, text).expect("write");
        let time = UNIX_EPOCH + Duration::from_secs(time.try_into().expect("time"));
        fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(time))
            .expect("time");
    }

    /// A run with owner `s1` under way, and its step directory.
    fn world() -> (World, PathBuf) {
        let world = World::new(ForgeKind::GitHub, "acme/widgets#1");
        world.run.write("running", "s1\n").expect("running");
        let dir = world.run.step_dir("s1").expect("dir");
        (world, dir)
    }

    #[test]
    fn a_hand_back_between_the_look_and_the_renewal_is_the_next_looks() {
        // A line of this larch, and an old one, whose file's time is the cutoff.
        for line in ["700 10 100 100\n", "700 10\n"] {
            let (world, dir) = world();
            write_at(&dir.join("deadline"), line, 100);
            write_at(&dir.join("log.md"), "- t note: x\n", 300);
            let (event, renewals) = look(&owners(&world.run), 310, None, 600);
            assert_eq!((event, renewals.len()), (Event::Waiting, 1), "{line:?}");
            write_at(&dir.join("handback.md"), "step: s1\n", 305);
            renew(&world.run, &renewals).expect("renew");
            let seen = owners(&world.run);
            assert_eq!(seen[0].deadline.text(), "910 10 100 300\n");
            assert_eq!(
                look(&seen, 311, None, 600).0,
                Event::Handback("s1".to_owned())
            );
            // With none, the progress already counted gives no more time.
            fs::remove_file(dir.join("handback.md")).expect("remove");
            let (event, renewals) = look(&owners(&world.run), 911, None, 600);
            assert!(matches!(event, Event::Late(_)) && renewals.is_empty());
        }
    }

    #[test]
    fn deadline_names_a_late_owners_hand_back_and_a_new_owner_starts_over() {
        let (world, dir) = world();
        let run = || {
            let args = DeadlineArgs {
                run: world.run.dir.clone(),
                step: "s1".to_owned(),
                minutes: 10,
                ci: false,
            };
            deadline(&args).expect("deadline").lines
        };
        let read = || {
            let text = fs::read_to_string(dir.join("deadline")).expect("deadline");
            Deadline::parse(&text, 0).expect("line")
        };
        let now = Pace::real().now();
        let (cutoff, handback) = (now - 900, dir.join("handback.md"));
        write_at(&dir.join("brief-own.md"), "x", cutoff - 5);
        write_at(&handback, "step: s1\n", cutoff - 60);
        write_at(
            &dir.join("deadline"),
            &format!("{} 10\n", now - 300),
            cutoff,
        );
        // A predecessor's hand-back is none of this owner's: more time.
        assert!(run()[0].starts_with("deadline s1 "));
        assert_eq!(read().cutoff, cutoff);
        assert!(read().due >= now + 600 && read().seen >= now);
        // Its own, written before that renewal, is named, and nothing changes.
        write_at(&handback, "step: s1\n", now - 300);
        let before = read();
        assert_eq!(run(), ["handback s1"]);
        assert_eq!(read(), before);
        // A brief since is a new owner's, whose cutoff is its own start.
        write_at(&dir.join("brief-own-2.md"), "x", now - 1);
        assert!(run()[0].starts_with("deadline s1 "));
        assert!(read().cutoff >= now);
    }

    #[test]
    fn a_hand_back_of_the_second_a_successor_starts_in_is_its_predecessors() {
        let (world, dir) = world();
        let args = DeadlineArgs {
            run: world.run.dir.clone(),
            step: "s1".to_owned(),
            minutes: 10,
            ci: false,
        };
        let handback = dir.join("handback.md");
        let now = Pace::real().now();
        write_at(&dir.join("deadline"), "700 10 100 100\n", 100);
        write_at(&dir.join("brief-own-2.md"), "x", now);
        write_at(&handback, "step: s1\n", now);
        let lines = deadline(&args).expect("deadline").lines;
        assert!(lines[0].starts_with("deadline s1 "), "{lines:?}");
        let seen = owners(&world.run);
        let cutoff = seen[0].deadline.cutoff;
        assert!(cutoff > now && cutoff <= Pace::real().now(), "{cutoff}");
        assert_eq!(look(&seen, cutoff, None, 600).0, Event::Waiting);
        // The successor's own, however quick, is found.
        fs::write(&handback, "step: s1\n").expect("write");
        assert_eq!(
            look(&owners(&world.run), cutoff, None, 600).0,
            Event::Handback("s1".to_owned())
        );
        assert_eq!(deadline(&args).expect("deadline").lines, ["handback s1"]);
    }
}
