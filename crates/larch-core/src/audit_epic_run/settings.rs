//! The audit's settings. Each is read from a `LARCH_AUDIT_EPIC_RUN_<NAME>`
//! environment variable; unset or blank keeps the default, and a malformed
//! value is refused with its name rather than guessed.
//!
//! A verb that brings a setting reads it here with [`read`] and lists it in
//! the settings table of `docs/audit-epic-run.md`.

/// The prefix of every setting's environment variable.
pub const ENV_PREFIX: &str = "LARCH_AUDIT_EPIC_RUN_";

/// Read the setting `name` through `lookup`, given the variable's full name,
/// and parse it with `parse`. `wants` says what a well-formed value is.
///
/// # Errors
/// Names a malformed setting.
pub fn read<T>(
    lookup: impl Fn(&str) -> Option<String>,
    name: &str,
    default: T,
    wants: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<T, String> {
    let variable = format!("{ENV_PREFIX}{name}");
    let Some(text) = lookup(&variable) else {
        return Ok(default);
    };
    let text = text.trim();
    if text.is_empty() {
        return Ok(default);
    }
    parse(text).ok_or_else(|| format!("{variable} must be {wants}"))
}

#[cfg(test)]
mod tests {
    use super::read;

    #[test]
    fn unset_keeps_the_default_and_a_malformed_value_is_refused_by_name() {
        let with = |value: Option<&str>| {
            read(
                |name| {
                    assert_eq!(name, "LARCH_AUDIT_EPIC_RUN_SECONDS");
                    value.map(str::to_owned)
                },
                "SECONDS",
                30_u64,
                "a whole number of seconds",
                |text| text.parse().ok(),
            )
        };
        assert_eq!(with(None), Ok(30));
        assert_eq!(with(Some("  ")), Ok(30));
        assert_eq!(with(Some(" 45 ")), Ok(45));
        assert_eq!(
            with(Some("soon")),
            Err("LARCH_AUDIT_EPIC_RUN_SECONDS must be a whole number of seconds".to_owned())
        );
    }
}
