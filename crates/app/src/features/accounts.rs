//! Names of users and groups, from every account source the system uses.

use dualpane_core::tr;
use std::process::{Command, Stdio};

/// Which of the system's account lists to search.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Accounts {
    Users,
    Groups,
}

impl Accounts {
    fn entry(self, key: &str) -> Option<Vec<String>> {
        let database = match self {
            Self::Users => "passwd",
            Self::Groups => "group",
        };
        // Reading /etc/passwd would miss accounts from a directory service.
        let output = Command::new("getent")
            .args(["--", database, key])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let line = String::from_utf8(output.stdout).ok()?;
        let fields: Vec<_> = line.lines().next()?.split(':').map(str::to_owned).collect();
        (output.status.success() && fields.len() > 2).then_some(fields)
    }

    /// The name of an account, or its number when it has none.
    pub fn name(self, id: u32) -> String {
        self.entry(&id.to_string())
            .filter(|fields| fields[2] == id.to_string())
            .map_or_else(|| id.to_string(), |mut fields| fields.remove(0))
    }

    /// Finds an account by name or, like `chown`, by number.
    pub fn id(self, name: &str) -> Result<u32, String> {
        let name = name.trim();
        let missing = || match self {
            Self::Users => tr!("There is no user “{name}”", name),
            Self::Groups => tr!("There is no group “{name}”", name),
        };
        if name.is_empty() {
            return Err(missing());
        }
        if let Some(fields) = self.entry(name)
            && fields[0] == name
        {
            return fields[2].parse().map_err(|_| missing());
        }
        // The highest number means "leave unchanged" to the system.
        name.parse()
            .ok()
            .filter(|id| *id != u32::MAX)
            .ok_or_else(missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_resolve_by_name_and_number() {
        assert_eq!(Accounts::Users.name(0), "root");
        assert_eq!(Accounts::Users.id("root"), Ok(0));
        assert_eq!(Accounts::Groups.id(" root "), Ok(0));
        assert_eq!(Accounts::Users.id("3999999999"), Ok(3_999_999_999));
        assert_eq!(Accounts::Users.name(3_999_999_999), "3999999999");
        for wrong in ["", "no such user", "-1", "4294967295", "root:x"] {
            assert!(Accounts::Users.id(wrong).is_err(), "{wrong:?}");
        }
    }
}
