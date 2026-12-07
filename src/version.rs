//! The version line names the commit that produced the binary, so an installed
//! probe can tell a release artifact from a build of another checkout.

pub const COMMIT: &str = env!("BATON_BUILD_COMMIT");

pub const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("BATON_BUILD_COMMIT"),
    ")"
);

#[cfg(test)]
mod tests {
    use super::{COMMIT, VERSION};

    #[test]
    fn the_build_commit_is_a_full_sha_or_unknown() {
        assert!(
            COMMIT == "unknown"
                || (COMMIT.len() == 40 && COMMIT.chars().all(|c| c.is_ascii_hexdigit())),
            "{COMMIT}"
        );
    }

    #[test]
    fn the_version_names_the_package_and_the_build_commit() {
        assert!(VERSION.starts_with(env!("CARGO_PKG_VERSION")), "{VERSION}");
        assert!(VERSION.contains(COMMIT), "{VERSION}");
    }
}
