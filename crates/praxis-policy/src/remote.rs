use praxis_protocol::protocol::Origin;
use std::path::Path;

/// Select one configured user without combining grants from different entries.
pub fn grants<'a, P: 'a>(
    origin: &Origin,
    remotes: impl IntoIterator<Item = (&'a str, &'a str, &'a [P])>,
) -> Result<&'a [P], String> {
    remotes
        .into_iter()
        .find_map(|(channel, user, allow)| {
            (channel == origin.channel && user == origin.user).then_some(allow)
        })
        .ok_or_else(|| {
            format!(
                "origin {}/{} is not a configured remote",
                origin.channel, origin.user
            )
        })
}

pub fn require<P: PartialEq>(origin: &Origin, allow: &[P], needed: P) -> Result<(), String> {
    if allow.contains(&needed) {
        Ok(())
    } else {
        Err(format!(
            "remote {}/{} lacks required permission",
            origin.channel, origin.user
        ))
    }
}

/// A requested workspace whose project could not be resolved is never admitted.
/// Do not include the requested path in a denial.
pub fn admitted(project: Option<&Path>, allowed: &[String]) -> bool {
    project.is_some_and(|path| allowed.iter().any(|root| Path::new(root) == path))
}

pub fn reject_remote(origin: Option<&Origin>, method: &str) -> Result<(), String> {
    if let Some(origin) = origin {
        return Err(format!(
            "method {method} is not available to remote {}/{}",
            origin.channel, origin.user
        ));
    }
    Ok(())
}

pub fn reject_remote_caller(
    origin: Option<&Origin>,
    caller: Option<&str>,
) -> Result<(), &'static str> {
    if origin.is_some() && caller.is_some() {
        return Err("a remote call cannot specify caller");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_are_scoped_to_both_channel_and_user() {
        let origin = Origin {
            channel: "feishu".into(),
            user: "a".into(),
        };
        let remotes = [
            ("telegram", "a", &["control"][..]),
            ("feishu", "b", &["control"][..]),
            ("feishu", "a", &["read"][..]),
        ];
        assert!(grants(&origin, remotes[..2].iter().copied()).is_err());
        let allow = grants(&origin, remotes).unwrap();
        assert!(require(&origin, allow, "read").is_ok());
        assert!(require(&origin, allow, "control").is_err());
    }

    #[test]
    fn admission_requires_the_resolved_project_root() {
        let allowed = [String::from("/project")];
        assert!(admitted(Some(Path::new("/project")), &allowed));
        assert!(!admitted(Some(Path::new("/project/other")), &allowed));
        assert!(!admitted(None, &allowed));
    }
}
