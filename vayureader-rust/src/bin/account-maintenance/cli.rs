use std::{collections::HashMap, str::FromStr};
use uuid::Uuid;

pub const USAGE: &str = "Usage: account-maintenance <command> [arguments]\n\n\
Commands:\n\
  create-super-admin --name NAME --contact CONTACT --password PASSWORD\n\
  create-user --name NAME --phone 10_DIGITS\n\
  manage-users <user|admin> <delete|block|unblock> <--contact|--id|--device> VALUE [--yes]\n\
  reset-admin-password --contact CONTACT --password PASSWORD\n\
  seed-admin NAME CONTACT PASSWORD\n\
  --help\n\n\
Examples:\n\
  account-maintenance create-super-admin --name 'Admin Name' --contact 9999988888 --password SecurePass123\n\
  account-maintenance create-user --name 'User Name' --phone 9999988888\n\
  account-maintenance manage-users user block --contact 9999988888\n\
  account-maintenance manage-users admin delete --id UUID --yes\n\
  account-maintenance reset-admin-password --contact 9999988888 --password NewSecurePass123\n\
  account-maintenance seed-admin 'Admin Name' 9999988888 SecurePass123\n\n\
Deletes require --yes. Password arguments may be visible in process listings; use only on trusted hosts.";

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Help,
    CreateSuperAdmin {
        name: String,
        contact: String,
        password: String,
    },
    CreateUser {
        name: String,
        phone: String,
    },
    ManageUsers {
        entity: Entity,
        action: Action,
        identifier: Identifier,
        confirmed: bool,
    },
    ResetAdminPassword {
        contact: String,
        password: String,
    },
    SeedAdmin {
        name: String,
        contact: String,
        password: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Entity {
    User,
    Admin,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Delete,
    Block,
    Unblock,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Identifier {
    Id(Uuid),
    Contact(String),
    Device(String),
}

pub fn parse_args<I, S>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args = args
        .into_iter()
        .map(|arg| arg.as_ref().to_owned())
        .collect::<Vec<_>>();
    let Some((command, rest)) = args.split_first() else {
        return Err("A command is required".into());
    };

    match command.as_str() {
        "--help" | "-h" if rest.is_empty() => Ok(Command::Help),
        "create-super-admin" => {
            let options = named_options(rest, &["name", "contact", "password"])?;
            let name = required(&options, "name")?;
            let contact = required(&options, "contact")?;
            let password = required(&options, "password")?;
            validate_admin_password(&password)?;
            Ok(Command::CreateSuperAdmin {
                name,
                contact,
                password,
            })
        }
        "create-user" => {
            let options = named_options(rest, &["name", "phone"])?;
            let name = required(&options, "name")?;
            let phone = required(&options, "phone")?;
            validate_user_phone(&phone)?;
            Ok(Command::CreateUser { name, phone })
        }
        "manage-users" => parse_manage_users(rest),
        "reset-admin-password" => {
            let options = named_options(rest, &["contact", "password"])?;
            let contact = required(&options, "contact")?;
            let password = required(&options, "password")?;
            validate_admin_password(&password)?;
            Ok(Command::ResetAdminPassword { contact, password })
        }
        "seed-admin" => {
            if rest.len() != 3 {
                return Err("seed-admin requires exactly NAME CONTACT PASSWORD".into());
            }
            validate_admin_password(&rest[2])?;
            Ok(Command::SeedAdmin {
                name: rest[0].clone(),
                contact: rest[1].clone(),
                password: rest[2].clone(),
            })
        }
        other => Err(format!("Unknown command: {other}")),
    }
}

fn parse_manage_users(args: &[String]) -> Result<Command, String> {
    if args.len() < 4 {
        return Err("manage-users requires TYPE ACTION IDENTIFIER VALUE".into());
    }
    let entity = match args[0].as_str() {
        "user" => Entity::User,
        "admin" => Entity::Admin,
        other => return Err(format!("Invalid type '{other}'; use user or admin")),
    };
    let action = match args[1].as_str() {
        "delete" => Action::Delete,
        "block" => Action::Block,
        "unblock" => Action::Unblock,
        other => {
            return Err(format!(
                "Invalid action '{other}'; use delete, block, or unblock"
            ));
        }
    };
    let (flag, value) = (&args[2], args[3].clone());
    if value.trim().is_empty() {
        return Err("Identifier value cannot be empty".into());
    }
    let identifier = match flag.as_str() {
        "--id" => Identifier::Id(Uuid::from_str(&value).map_err(|_| "--id must be a valid UUID")?),
        "--contact" => Identifier::Contact(value),
        "--device" if entity == Entity::User => Identifier::Device(value),
        "--device" => return Err("--device is only valid for users".into()),
        other => return Err(format!("Invalid identifier flag: {other}")),
    };
    let confirmed = match &args[4..] {
        [] => false,
        [flag] if flag == "--yes" => true,
        _ => return Err("Only the optional --yes flag is supported".into()),
    };
    if action == Action::Delete && !confirmed {
        return Err("Delete requires explicit confirmation with --yes".into());
    }
    Ok(Command::ManageUsers {
        entity,
        action,
        identifier,
        confirmed,
    })
}

fn named_options(args: &[String], accepted: &[&str]) -> Result<HashMap<String, String>, String> {
    let mut options = HashMap::new();
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let Some(name) = flag.strip_prefix("--") else {
            return Err(format!("Unexpected argument: {flag}"));
        };
        if name.is_empty() {
            return Err("Empty option name".into());
        }
        let value = iter
            .next()
            .ok_or_else(|| format!("Missing value for {flag}"))?;
        if value.starts_with("--") {
            return Err(format!("Missing value for {flag}"));
        }
        if options.insert(name.to_owned(), value.to_owned()).is_some() {
            return Err(format!("Option {flag} was supplied more than once"));
        }
    }
    if let Some(unknown) = options.keys().find(|key| !accepted.contains(&key.as_str())) {
        return Err(format!("Unknown option: --{unknown}"));
    }
    Ok(options)
}

fn required(options: &HashMap<String, String>, name: &str) -> Result<String, String> {
    options
        .get(name)
        .filter(|value| !value.trim().is_empty())
        .cloned()
        .ok_or_else(|| format!("--{name} is required and cannot be empty"))
}

pub fn validate_user_phone(phone: &str) -> Result<(), String> {
    if phone.len() == 10 && phone.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(())
    } else {
        Err("Phone number must be exactly 10 digits".into())
    }
}

pub fn validate_admin_password(password: &str) -> Result<(), String> {
    if password.chars().count() >= 8 {
        Ok(())
    } else {
        Err("Password must be at least 8 characters".into())
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, Command, Entity, Identifier, parse_args, validate_admin_password};
    use uuid::Uuid;

    #[test]
    fn parses_account_commands_and_legacy_seed_positional_arguments() {
        assert_eq!(
            parse_args([
                "create-super-admin",
                "--name",
                "Admin Name",
                "--contact",
                "1234567890",
                "--password",
                "SecurePass123"
            ])
            .unwrap(),
            Command::CreateSuperAdmin {
                name: "Admin Name".into(),
                contact: "1234567890".into(),
                password: "SecurePass123".into()
            }
        );
        assert_eq!(
            parse_args(["seed-admin", "Admin Name", "123", "SecurePass123"]).unwrap(),
            Command::SeedAdmin {
                name: "Admin Name".into(),
                contact: "123".into(),
                password: "SecurePass123".into()
            }
        );
        assert_eq!(parse_args(["--help"]).unwrap(), Command::Help);
    }

    #[test]
    fn enforces_creation_and_reset_input_validation() {
        assert!(parse_args(["create-user", "--name", "Ada", "--phone", "1234567890"]).is_ok());
        assert!(parse_args(["create-user", "--name", "Ada", "--phone", "+1234567890"]).is_err());
        assert!(parse_args(["create-user", "--name", "Ada", "--phone", "123"]).is_err());
        assert!(
            parse_args([
                "create-super-admin",
                "--name",
                "Ada",
                "--contact",
                "123",
                "--password",
                "short"
            ])
            .is_err()
        );
        assert!(
            parse_args([
                "reset-admin-password",
                "--contact",
                "123",
                "--password",
                "short"
            ])
            .is_err()
        );
        assert!(parse_args(["seed-admin", "Admin Name", "123", "short"]).is_err());
        assert!(validate_admin_password("LongEnough").is_ok());
    }

    #[test]
    fn management_restricts_identifiers_and_requires_delete_confirmation() {
        let id = Uuid::from_u128(1);
        let id_string = id.to_string();
        assert_eq!(
            parse_args([
                "manage-users",
                "admin",
                "delete",
                "--id",
                id_string.as_str(),
                "--yes"
            ])
            .unwrap(),
            Command::ManageUsers {
                entity: Entity::Admin,
                action: Action::Delete,
                identifier: Identifier::Id(id),
                confirmed: true
            }
        );
        assert!(parse_args(["manage-users", "user", "delete", "--contact", "1234567890"]).is_err());
        assert!(parse_args(["manage-users", "admin", "block", "--device", "device"]).is_err());
        assert!(parse_args(["manage-users", "user", "unblock", "--id", "not-a-uuid"]).is_err());
    }

    #[test]
    fn rejects_unknown_duplicate_and_incomplete_options() {
        assert!(
            parse_args([
                "create-user",
                "--name",
                "Ada",
                "--phone",
                "1234567890",
                "--extra",
                "x"
            ])
            .is_err()
        );
        assert!(
            parse_args([
                "create-user",
                "--name",
                "Ada",
                "--name",
                "Grace",
                "--phone",
                "1234567890"
            ])
            .is_err()
        );
        assert!(parse_args(["reset-admin-password", "--contact", "123", "--password"]).is_err());
        assert!(parse_args(["seed-admin", "only", "two"]).is_err());
        assert!(parse_args(["unknown"]).is_err());
    }
}
