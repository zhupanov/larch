use super::*;

const GOOD: &str = "#### Where the run stands\nx\n#### First\nnone.\n#### Instructions\nnone.\n";

fn fault(text: &str) -> String {
    check_form(text).expect_err(text)
}

#[test]
fn the_form_names_each_fault() {
    assert_eq!(check_form(GOOD), Ok(()));
    assert!(
        fault("#### Where the run stands\nx\n#### Instructions\nnone.\n")
            .contains("`#### First` is missing")
    );
    assert!(
        fault("#### First\nx\n#### Where the run stands\nx\n#### Instructions\nnone.\n")
            .contains("order")
    );
    assert!(
        fault("#### Where the run stands\nx\n#### First\n\n#### Instructions\nnone.\n")
            .contains("`#### First` has no text under it")
    );
    assert!(fault(&format!("{GOOD}#### Instructions\nmore\n")).contains("more than once"));
    assert!(fault(&format!("\nlead\n{GOOD}")).contains("line 2 is text before the first heading"));
    assert!(
        fault(&format!("{GOOD}### Status\n")).contains("`### Status` is a level 1 to 3 heading")
    );
    assert!(fault(&format!("{GOOD}<!-- implement-epic:state:begin -->\n")).contains("marker"));
    assert!(fault(&format!("{GOOD}<!-- larch:x -->\n")).contains("marker"));
    let long = format!("{GOOD}{}", "line\n".repeat(55));
    assert!(fault(&long).contains("61 lines, more than 60"));
    assert_eq!(
        check_form(&format!("{GOOD}{}", "line\n".repeat(54))),
        Ok(())
    );
    assert_eq!(check_form(&format!("\n{GOOD}#hashtag\n")), Ok(()));
}

fn paths(text: &str) -> Result<Vec<Named>, String> {
    let roots = ["/root".to_owned(), "/private/root".to_owned()];
    let steps = ["s3".to_owned(), "s4".to_owned()];
    check_paths(text, &roots, &steps)
}

#[test]
fn step_files_are_named_by_their_whole_path() {
    let named = paths(
        "See /root/r1/steps/s3/fix.patch, then `/root/r 1/steps/s3/a b.patch`.\n\
         Carry /private/root/r2/steps/s4 and /root/r1/steps/s3/fix.patch!\n",
    )
    .expect("good paths");
    let flat: Vec<(&str, &str, &str)> = named
        .iter()
        .map(|n| (n.run_dir.as_str(), n.step.as_str(), n.path.as_str()))
        .collect();
    assert_eq!(
        flat,
        [
            ("r1", "s3", "fix.patch"),
            ("r 1", "s3", "a b.patch"),
            ("r2", "s4", ""),
        ]
    );
    for (bad, why) in [
        (
            "steps/s3/fix.patch",
            "`steps/s3/fix.patch` on line 2: it is not under",
        ),
        ("../x.bundle", "`../x.bundle` on line 2: it is not under"),
        ("/root/r1/steps/s3/../s4/a", "a path segment is `..`"),
        (
            "/root/r1/steps/s9/a",
            "`s9` is not a step of the state table",
        ),
        ("/root/r1/steps/s3/..", "a path segment is `.` or `..`"),
        ("/root/r1/steps/s3/...", "a path segment is `.` or `..`"),
        (
            "/root/r1/notes/x.patch",
            "it is not `<run root>/<run dir>/steps/<step>",
        ),
        ("/root/r1/steps/s3/a.patch", ""),
    ] {
        let result = paths(&format!("one\n{bad}\n"));
        if why.is_empty() {
            assert!(result.is_ok(), "{bad}");
        } else {
            let error = result.expect_err(bad);
            assert!(
                error.contains(why) && error.contains("line 2"),
                "{bad}: {error}"
            );
        }
    }
    assert_eq!(paths("an epic.patch-free line, a patch."), Ok(Vec::new()));
}
