//! The approvals-lift section an earlier larch wrote into an issue (#9201).
//! Nothing writes one now, and it authorizes nothing (#9524).

use larch_core::implement_epic::forge::ForgeKind;

/// The section for `main`, where the requirement owed `owed`, and the filing
/// marker of item `key`, word for word as an earlier `/issue` or `/epic`
/// ended a body with them.
#[must_use]
pub fn legacy_lift_section(kind: ForgeKind, owed: &str, key: u8) -> String {
    let how = match kind {
        ForgeKind::GitHub => {
            "It is merged by an admin merge of that PR at that head; nothing in the repository's settings changes."
        }
        ForgeKind::GitLab => {
            "The requirement's settings are lifted for that merge, then restored and read back; if a run is stopped in that window, the next run restores them."
        }
    };
    format!(
        "## Merging without an approval\n\n\
         This project requires an approval to merge into `main`: {owed}.\n\n\
         The run that merges this issue's PR may merge it without one, for that merge alone, \
         once the PR is green and reviewed to agreement, at its agreed head.\n{how}\n\n\
         <!-- larch:approvals-lift -->\n<!-- larch:filed-by epic run-1 {key} -->"
    )
}
