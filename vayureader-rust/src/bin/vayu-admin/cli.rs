use crate::{
    error::ApiError,
    services::{audit, auth, otp},
    state::AppState,
};
use serde_json::json;
use std::{
    error::Error,
    io::{self, IsTerminal, Write},
    process::{Command, Stdio},
    str::FromStr,
};
use uuid::Uuid;
use vayureader_backend::{
    models::{ADMIN_PERMISSIONS, Admin, NewAdmin},
    repositories::postgres::{AdminRepository, PageRequest, UserRepository},
};

pub const USAGE: &str = "Usage: vayu-admin [--help | --version | users | user | admins | audits | maintenance]\n\n\
Without a command, starts the interactive administrator menu. Every session requires\n\
password and OTP authentication. Commands:\n\
  users        List recent users\n\
  user         Enable or disable a user by exact phone number\n\
  admins       Open administrator management\n\
  audits       View recent administrator audit records\n\
  maintenance  Run an allowlisted maintenance task\n";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CliCommand {
    Interactive,
    Users,
    User,
    Admins,
    Audits,
    Maintenance,
    Help,
    Version,
}

pub fn parse_args<I, S>(args: I) -> Result<CliCommand, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args = args.into_iter().collect::<Vec<_>>();
    match args.as_slice() {
        [] => Ok(CliCommand::Interactive),
        [arg] => match arg.as_ref() {
            "--help" | "-h" => Ok(CliCommand::Help),
            "--version" | "-V" => Ok(CliCommand::Version),
            "users" => Ok(CliCommand::Users),
            "user" => Ok(CliCommand::User),
            "admins" => Ok(CliCommand::Admins),
            "audits" => Ok(CliCommand::Audits),
            "maintenance" => Ok(CliCommand::Maintenance),
            other => Err(format!("Unknown command or option: {other}")),
        },
        [_, _] => Err("Only one command or option may be supplied".into()),
        _ => Err("Too many command-line arguments".into()),
    }
}

#[derive(Clone, Debug)]
pub struct CliAdmin {
    pub id: Uuid,
    pub name: String,
    pub contact: String,
    pub permissions: Vec<String>,
    token_version: i32,
}

const AVAILABLE_PERMISSIONS: &[&str] = ADMIN_PERMISSIONS;
const DUMMY_PASSWORD_HASH: &str = "$2b$12$LhOq917wD.JbJzT2eKkPmeQ7p0Q8kZ4uS/XN2Gg0Q9g/7sR1iBvjW";

pub async fn login(state: &AppState) -> Result<CliAdmin, Box<dyn Error>> {
    println!("Secure administrator login (password + OTP required)\n");
    let contact = loop {
        let entered = prompt("Contact number: ")?;
        let contact = digits_only(&entered);
        if (10..=15).contains(&contact.len()) {
            break contact;
        }
        println!("Enter a contact number containing 10–15 digits.");
    };
    let password = prompt_secret("Password: ")?;

    let admin = AdminRepository::new(state.0.db.clone())
        .find_by_contact(&contact)
        .await?;
    let valid = auth::verify_password(
        password,
        admin
            .as_ref()
            .map(|row| row.password_hash.clone())
            .unwrap_or_else(|| DUMMY_PASSWORD_HASH.to_owned()),
    )
    .await?;
    let admin = admin
        .filter(|_| valid)
        .ok_or_else(|| ApiError::unauthorized("Invalid credentials"))?;
    if !admin.is_verified {
        return Err(ApiError::forbidden(
            "Complete administrator security setup before using the CLI",
        )
        .into());
    }

    let code = otp::generate_otp();
    let login_token = otp::generate_login_token();
    otp::save_otp(state, &contact, &code, &login_token, "").await?;
    otp::send_otp(state.clone(), contact.clone(), code.clone()).await;
    if state.0.config.skip_otp_send {
        println!("Development OTP (SMS skipped): {code}");
    }
    let supplied = prompt("Six-digit OTP: ")?;
    otp::verify_otp(state, &contact, supplied.trim(), &login_token, "").await?;

    let identity = CliAdmin {
        id: admin.id,
        name: admin.name,
        contact: admin.contact,
        permissions: admin.permissions,
        token_version: admin.token_version,
    };
    audit::record_admin_action(
        state,
        audit::AdminAuditEntry {
            action: "READ".into(),
            resource_type: "ADMIN".into(),
            resource_id: identity.id.to_string(),
            admin_id: identity.id.to_string(),
            admin_name: identity.name.clone(),
            admin_contact: identity.contact.clone(),
            details: json!({"event":"CLI_LOGIN_2FA"}),
        },
    )
    .await;
    println!("\nAuthenticated as {} ({})\n", identity.name, identity.id);
    Ok(identity)
}

pub async fn run_cli(
    state: &AppState,
    admin: &CliAdmin,
    command: CliCommand,
) -> Result<(), Box<dyn Error>> {
    if command != CliCommand::Interactive {
        return run_command(state, admin, command).await;
    }
    loop {
        println!(
            "Administrator options:\n  1) View recent users\n  2) Manage a user\n  3) Manage administrators\n  4) View audit logs\n  5) Run maintenance\n  6) Exit / logout"
        );
        match prompt("Select an option: ")?.trim() {
            "1" => run_command(state, admin, CliCommand::Users).await?,
            "2" => run_command(state, admin, CliCommand::User).await?,
            "3" => run_command(state, admin, CliCommand::Admins).await?,
            "4" => run_command(state, admin, CliCommand::Audits).await?,
            "5" => run_command(state, admin, CliCommand::Maintenance).await?,
            "6" => break,
            _ => println!("Choose a number from 1 to 6."),
        }
    }
    Ok(())
}

async fn run_command(
    state: &AppState,
    admin: &CliAdmin,
    command: CliCommand,
) -> Result<(), Box<dyn Error>> {
    match command {
        CliCommand::Users => view_users(state, admin).await,
        CliCommand::User => manage_user(state, admin).await,
        CliCommand::Admins => manage_admins(state, admin).await,
        CliCommand::Audits => view_audits(state, admin).await,
        CliCommand::Maintenance => run_maintenance(state, admin).await,
        CliCommand::Interactive | CliCommand::Help | CliCommand::Version => Ok(()),
    }
}

async fn view_users(state: &AppState, admin: &CliAdmin) -> Result<(), Box<dyn Error>> {
    authorize(state, admin, "view_user_audit").await?;
    let users = UserRepository::new(state.0.db.clone())
        .list(None, PageRequest::new(50, 0))
        .await?
        .items;
    if users.is_empty() {
        println!("No users found.\n");
        return Ok(());
    }
    for user in users {
        println!(
            "{} | {} | {} | {} | {}",
            user.id,
            user.name,
            user.phone_number,
            user.created_at.format("%Y-%m-%d %H:%M:%S UTC"),
            if user.is_blocked {
                "DISABLED"
            } else {
                "ACTIVE"
            }
        );
    }
    println!();
    Ok(())
}

async fn manage_user(state: &AppState, admin: &CliAdmin) -> Result<(), Box<dyn Error>> {
    // There is no dedicated manage-users permission in the service's current permission set.
    authorize(state, admin, "manage_admins").await?;
    let phone = digits_only(&prompt("Exact user phone number: ")?);
    if !(10..=15).contains(&phone.len()) {
        println!("Phone number must contain 10–15 digits.\n");
        return Ok(());
    }
    let user = UserRepository::new(state.0.db.clone())
        .find_by_phone(&phone)
        .await?;
    let Some(user) = user else {
        println!("No user found for that exact phone number.\n");
        return Ok(());
    };
    let desired_blocked = !user.is_blocked;
    println!(
        "{} ({}) is currently {}.",
        user.name,
        user.phone_number,
        if user.is_blocked {
            "DISABLED"
        } else {
            "ACTIVE"
        }
    );
    let confirmation = if desired_blocked { "disable" } else { "enable" };
    if !confirm(&format!("Type 'yes' to {confirmation} this user: "))? {
        println!("No changes made.\n");
        return Ok(());
    }
    let admin = authorize(state, admin, "manage_admins").await?;
    UserRepository::new(state.0.db.clone())
        .set_blocked_and_revoke_tokens(user.id, desired_blocked)
        .await?
        .ok_or_else(|| ApiError::not_found("User disappeared while changing block status"))?;
    audit::record_admin_action(
        state,
        audit::AdminAuditEntry {
            action: "UPDATE".into(),
            resource_type: "ADMIN".into(),
            resource_id: user.id.to_string(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name.clone(),
            admin_contact: admin.contact.clone(),
            details: json!({"resource":"USER","changed":"is_blocked","oldValue":user.is_blocked,"newValue":desired_blocked,"phone":user.phone_number}),
        },
    )
    .await;
    println!(
        "User is now {}.\n",
        if desired_blocked {
            "DISABLED"
        } else {
            "ACTIVE"
        }
    );
    Ok(())
}

async fn manage_admins(state: &AppState, admin: &CliAdmin) -> Result<(), Box<dyn Error>> {
    loop {
        let admin = authorize(state, admin, "manage_admins").await?;
        println!(
            "Administrator management:\n  1) View admins\n  2) Create admin\n  3) Update permissions\n  4) Reset admin password\n  5) Back"
        );
        match prompt("Select an option: ")?.trim() {
            "1" => list_admins(state).await?,
            "2" => create_admin(state, &admin).await?,
            "3" => update_admin_permissions(state, &admin).await?,
            "4" => reset_admin_password(state, &admin).await?,
            "5" => return Ok(()),
            _ => println!("Choose a number from 1 to 5."),
        }
    }
}

async fn list_admins(state: &AppState) -> Result<(), Box<dyn Error>> {
    let admins = AdminRepository::new(state.0.db.clone())
        .list(None, PageRequest::new(100, 0))
        .await?
        .items;
    if admins.is_empty() {
        println!("No administrators found.\n");
    }
    for item in admins {
        println!(
            "{} | {} | {} | verified={} | permissions={}",
            item.id,
            item.name,
            item.contact,
            item.is_verified,
            item.permissions.join(",")
        );
    }
    Ok(())
}

async fn create_admin(state: &AppState, actor: &CliAdmin) -> Result<(), Box<dyn Error>> {
    let name = normalize_name(&prompt("Name: ")?);
    let contact = digits_only(&prompt("Contact number: ")?);
    let password = prompt_secret("Initial password (8–100 characters): ")?;
    let permissions = prompt_permissions("Permissions (comma-separated, blank for none): ")?;
    if !(2..=100).contains(&name.chars().count())
        || !(10..=15).contains(&contact.len())
        || !(8..=100).contains(&password.len())
    {
        println!("Invalid name, contact number, or password length.\n");
        return Ok(());
    }
    let actor = authorize(state, actor, "manage_admins").await?;
    ensure_permission_subset(&permissions, &actor.permissions)?;
    let hash = auth::hash_password(password).await?;
    let created = AdminRepository::new(state.0.db.clone())
        .create(&NewAdmin {
            name,
            contact,
            permissions,
            created_by: Some(actor.name.clone()),
            password_hash: hash,
            is_verified: Some(false),
            security_questions: Some(json!([])),
        })
        .await?;
    audit::record_admin_action(
        state,
        audit::AdminAuditEntry {
            action: "CREATE".into(),
            resource_type: "ADMIN".into(),
            resource_id: created.id.to_string(),
            admin_id: actor.id.to_string(),
            admin_name: actor.name.clone(),
            admin_contact: actor.contact.clone(),
            details: json!({"contact":created.contact,"permissions":created.permissions}),
        },
    )
    .await;
    println!(
        "Created unverified administrator {} ({}).\n",
        created.name, created.id
    );
    Ok(())
}

async fn update_admin_permissions(
    state: &AppState,
    actor: &CliAdmin,
) -> Result<(), Box<dyn Error>> {
    let actor = authorize(state, actor, "manage_admins").await?;
    let target_id = match prompt_admin_id()? {
        Some(id) => id,
        None => return Ok(()),
    };
    let target = get_admin(state, target_id).await?;
    ensure_target_manageable(&actor, target.id, &target.permissions)?;
    let next = prompt_permissions("New permissions (comma-separated): ")?;
    let actor = authorize(state, &actor, "manage_admins").await?;
    ensure_target_manageable(&actor, target.id, &target.permissions)?;
    ensure_permission_subset(&next, &actor.permissions)?;
    AdminRepository::new(state.0.db.clone())
        .update_permissions(target.id, &next)
        .await?
        .ok_or_else(|| ApiError::not_found("Administrator not found"))?;
    audit::record_admin_action(
        state,
        audit::AdminAuditEntry {
            action: "UPDATE".into(),
            resource_type: "ADMIN".into(),
            resource_id: target.id.to_string(),
            admin_id: actor.id.to_string(),
            admin_name: actor.name.clone(),
            admin_contact: actor.contact.clone(),
            details: json!({"changed":"permissions","old":target.permissions,"new":next}),
        },
    )
    .await;
    println!("Administrator permissions updated.\n");
    Ok(())
}

async fn reset_admin_password(state: &AppState, actor: &CliAdmin) -> Result<(), Box<dyn Error>> {
    let actor = authorize(state, actor, "manage_admins").await?;
    let target_id = match prompt_admin_id()? {
        Some(id) => id,
        None => return Ok(()),
    };
    if target_id == actor.id {
        println!("Use the regular account recovery flow to reset your own password.\n");
        return Ok(());
    }
    let target = get_admin(state, target_id).await?;
    ensure_target_manageable(&actor, target.id, &target.permissions)?;
    let password = prompt_secret("New password (8–100 characters): ")?;
    if !(8..=100).contains(&password.len()) {
        println!("Password must contain 8–100 characters.\n");
        return Ok(());
    }
    if !confirm("Type 'yes' to reset the password and clear security questions: ")? {
        println!("No changes made.\n");
        return Ok(());
    }
    let actor = authorize(state, &actor, "manage_admins").await?;
    ensure_target_manageable(&actor, target.id, &target.permissions)?;
    let hash = auth::hash_password(password).await?;
    AdminRepository::new(state.0.db.clone())
        .force_recovery_reset(target.id, &hash)
        .await?
        .ok_or_else(|| ApiError::not_found("Administrator disappeared during password reset"))?;
    audit::record_admin_action(
        state,
        audit::AdminAuditEntry {
            action: "UPDATE".into(),
            resource_type: "ADMIN".into(),
            resource_id: target.id.to_string(),
            admin_id: actor.id.to_string(),
            admin_name: actor.name.clone(),
            admin_contact: actor.contact.clone(),
            details: json!({"action":"FORCED_PASSWORD_RESET","securityQuestionsPurged":true,"verificationRevoked":true}),
        },
    )
    .await;
    println!("Password reset; verification and active tokens revoked.\n");
    Ok(())
}

async fn get_admin(state: &AppState, id: Uuid) -> Result<Admin, Box<dyn Error>> {
    AdminRepository::new(state.0.db.clone())
        .find_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("Administrator not found").into())
}

fn prompt_admin_id() -> Result<Option<Uuid>, Box<dyn Error>> {
    let raw = prompt("Target administrator ID (blank to cancel): ")?;
    if raw.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(Uuid::from_str(raw.trim()).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "Invalid administrator UUID")
    })?))
}

async fn view_audits(state: &AppState, admin: &CliAdmin) -> Result<(), Box<dyn Error>> {
    authorize(state, admin, "view_audit").await?;
    let filter = audit::AdminAuditFilter {
        action: optional_prompt("Action filter (blank for all): ")?,
        resource_type: optional_prompt("Resource type filter (blank for all): ")?,
        admin_name: optional_prompt("Admin name filter (blank for all): ")?,
        start_date: None,
        end_date: None,
    };
    let result = audit::list_admin_audit_logs(state, &filter, 1, 30).await?;
    let logs = result["logs"].as_array().cloned().unwrap_or_default();
    if logs.is_empty() {
        println!("No audit records found.\n");
    } else {
        for record in logs {
            println!("{}", serde_json::to_string_pretty(&record)?);
        }
        println!();
    }
    Ok(())
}

async fn run_maintenance(state: &AppState, admin: &CliAdmin) -> Result<(), Box<dyn Error>> {
    authorize(state, admin, "manage_admins").await?;
    println!(
        "Maintenance tasks:\n  1) Clean up stale logs (cleanup-logs)\n  2) Optimize PostgreSQL tables (db-optimize)\n  3) Back"
    );
    let selected = prompt("Select a task: ")?;
    if selected.trim() == "3" {
        return Ok(());
    }
    let Some((script_name, label)) = maintenance_task(selected.trim()) else {
        println!("No maintenance task selected.\n");
        return Ok(());
    };
    if !confirm(&format!("Run '{label}' now? Type 'yes' to confirm: "))? {
        println!("Maintenance cancelled.\n");
        return Ok(());
    }
    let admin = authorize(state, admin, "manage_admins").await?;

    let sibling_binary = std::env::current_exe()?
        .parent()
        .map(|directory| directory.join(script_name))
        .filter(|path| path.is_file());
    let result = if let Some(binary) = sibling_binary {
        Command::new(binary).status()?
    } else {
        Command::new("cargo")
            .arg("run")
            .arg("--bin")
            .arg(script_name)
            .arg("--")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()?
    };
    if result.success() {
        audit::record_admin_action(
            state,
            audit::AdminAuditEntry {
                action: "UPDATE".into(),
                resource_type: "ADMIN".into(),
                resource_id: "CLI_RUNNER".into(),
                admin_id: admin.id.to_string(),
                admin_name: admin.name.clone(),
                admin_contact: admin.contact.clone(),
                details: json!({"event":"MAINTENANCE_SCRIPT_EXEC","scriptRan":script_name}),
            },
        )
        .await;
        println!("Maintenance task completed.\n");
    } else {
        println!("Maintenance task failed with status {result}.\n");
    }
    Ok(())
}

pub async fn graceful_shutdown(state: AppState) {
    println!("\nClosing database connections...");
    state.0.db.close().await;
    drop(state);
    println!("Goodbye.\n");
}

fn require_permission(admin: &CliAdmin, permission: &str) -> Result<(), ApiError> {
    let identity = auth::AdminIdentity {
        id: admin.id,
        name: admin.name.clone(),
        contact: admin.contact.clone(),
        permissions: admin.permissions.clone(),
        sid: String::new(),
        token_version: 0,
        claims: auth::Claims {
            exp: 0,
            token_type: "admin".into(),
            user_id: None,
            admin_id: Some(admin.id.to_string()),
            sid: None,
            jti: None,
            token_version: 0,
            phone_number: None,
            contact: Some(admin.contact.clone()),
            name: Some(admin.name.clone()),
            device_id: None,
            permissions: admin.permissions.clone(),
            cnf: None,
        },
        bearer: String::new(),
    };
    auth::require_permission(&identity, permission)
}

async fn authorize(
    state: &AppState,
    admin: &CliAdmin,
    permission: &str,
) -> Result<CliAdmin, Box<dyn Error>> {
    let current = AdminRepository::new(state.0.db.clone())
        .find_by_id(admin.id)
        .await?
        .ok_or_else(|| ApiError::unauthorized("Administrator account no longer exists"))?;
    if current.token_version != admin.token_version {
        return Err(ApiError::unauthorized("Administrator session was revoked").into());
    }
    if !current.is_verified {
        return Err(ApiError::forbidden("Administrator security setup is required").into());
    }
    let refreshed = CliAdmin {
        permissions: current.permissions,
        ..admin.clone()
    };
    require_permission(&refreshed, permission)?;
    Ok(refreshed)
}

fn ensure_target_manageable(
    actor: &CliAdmin,
    target_id: Uuid,
    target_permissions: &[String],
) -> Result<(), ApiError> {
    if actor.id == target_id {
        return Err(ApiError::forbidden(
            "You cannot change permissions or reset the password of your own account",
        ));
    }
    ensure_permission_subset(target_permissions, &actor.permissions)
}

fn ensure_permission_subset(
    requested: &[String],
    actor_permissions: &[String],
) -> Result<(), ApiError> {
    if requested
        .iter()
        .any(|permission| !AVAILABLE_PERMISSIONS.contains(&permission.as_str()))
    {
        return Err(ApiError::bad_request("One or more permissions are invalid"));
    }
    if !actor_permissions.iter().any(|permission| permission == "*")
        && requested
            .iter()
            .any(|permission| !actor_permissions.contains(permission))
    {
        return Err(ApiError::forbidden(
            "You cannot grant permissions you do not possess",
        ));
    }
    Ok(())
}

fn prompt_permissions(message: &str) -> Result<Vec<String>, Box<dyn Error>> {
    println!("Available: {}", AVAILABLE_PERMISSIONS.join(", "));
    let raw = prompt(message)?;
    Ok(raw
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect())
}

fn optional_prompt(message: &str) -> Result<Option<String>, Box<dyn Error>> {
    let value = prompt(message)?;
    let value = value.trim();
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

fn confirm(message: &str) -> Result<bool, Box<dyn Error>> {
    Ok(prompt(message)?.trim().eq_ignore_ascii_case("yes"))
}

fn prompt(message: &str) -> Result<String, Box<dyn Error>> {
    print!("{message}");
    io::stdout().flush()?;
    let mut value = String::new();
    if io::stdin().read_line(&mut value)? == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "input closed").into());
    }
    Ok(value.trim_end_matches(['\r', '\n']).to_owned())
}

fn prompt_secret(message: &str) -> Result<String, Box<dyn Error>> {
    print!("{message}");
    io::stdout().flush()?;
    let stdin = io::stdin();
    let terminal = stdin.is_terminal();
    #[cfg(unix)]
    let hidden = terminal
        && Command::new("stty")
            .arg("-echo")
            .stdin(Stdio::inherit())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
    #[cfg(unix)]
    if terminal && !hidden {
        eprintln!("Warning: terminal password masking could not be enabled.");
    }
    #[cfg(not(unix))]
    if terminal {
        eprintln!("Warning: password input is not masked on this platform.");
    }

    let mut value = String::new();
    let read_result = stdin.read_line(&mut value);
    #[cfg(unix)]
    if hidden {
        let _ = Command::new("stty")
            .arg("echo")
            .stdin(Stdio::inherit())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        println!();
    }
    read_result?;
    if value.is_empty() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "input closed").into());
    }
    Ok(value.trim_end_matches(['\r', '\n']).to_owned())
}

fn digits_only(value: &str) -> String {
    value.chars().filter(char::is_ascii_digit).collect()
}

fn normalize_name(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn maintenance_task(choice: &str) -> Option<(&'static str, &'static str)> {
    match choice {
        "1" => Some(("cleanup-logs", "Clean up stale logs")),
        "2" => Some(("db-optimize", "Optimize PostgreSQL tables")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CliAdmin, CliCommand, ensure_permission_subset, ensure_target_manageable, maintenance_task,
        parse_args, require_permission,
    };
    use uuid::Uuid;

    #[test]
    fn parses_interactive_and_supported_commands() {
        assert_eq!(
            parse_args(Vec::<String>::new()).unwrap(),
            CliCommand::Interactive
        );
        assert_eq!(parse_args(["users"]).unwrap(), CliCommand::Users);
        assert_eq!(parse_args(["user"]).unwrap(), CliCommand::User);
        assert_eq!(parse_args(["admins"]).unwrap(), CliCommand::Admins);
        assert_eq!(parse_args(["audits"]).unwrap(), CliCommand::Audits);
        assert_eq!(
            parse_args(["maintenance"]).unwrap(),
            CliCommand::Maintenance
        );
        assert_eq!(parse_args(["--help"]).unwrap(), CliCommand::Help);
        assert_eq!(parse_args(["--version"]).unwrap(), CliCommand::Version);
    }

    #[test]
    fn rejects_unknown_or_ambiguous_arguments() {
        assert!(parse_args(["--admin"]).is_err());
        assert!(parse_args(["users", "audits"]).is_err());
        assert!(parse_args(["users", "audits", "admins"]).is_err());
    }

    #[test]
    fn permission_checks_deny_actions_without_explicit_permission() {
        let actor = CliAdmin {
            id: Uuid::nil(),
            name: "Read-only".into(),
            contact: "1234567890".into(),
            permissions: vec!["view_audit".into()],
            token_version: 0,
        };
        assert!(require_permission(&actor, "view_audit").is_ok());
        assert!(require_permission(&actor, "manage_admins").is_err());
        assert!(require_permission(&actor, "view_user_audit").is_err());
    }

    #[test]
    fn permission_updates_cannot_escalate_or_introduce_unknown_permissions() {
        let actor_permissions = vec!["manage_admins".to_owned(), "view_audit".to_owned()];
        assert!(ensure_permission_subset(&["view_audit".into()], &actor_permissions).is_ok());
        assert!(ensure_permission_subset(&["manage_pdfs".into()], &actor_permissions).is_err());
        assert!(ensure_permission_subset(&["root".into()], &["*".into()]).is_err());
        assert!(ensure_permission_subset(&["view_audit".into()], &["*".into()]).is_ok());
    }

    #[test]
    fn management_cannot_change_own_admin_access() {
        let actor = CliAdmin {
            id: Uuid::nil(),
            name: "Operator".into(),
            contact: "1234567890".into(),
            permissions: vec!["manage_admins".into()],
            token_version: 3,
        };
        assert!(ensure_target_manageable(&actor, actor.id, &actor.permissions).is_err());
        assert!(ensure_target_manageable(&actor, Uuid::from_u128(1), &[]).is_ok());
        assert!(
            ensure_target_manageable(&actor, Uuid::from_u128(1), &["manage_pdfs".into()]).is_err()
        );
    }

    #[test]
    fn maintenance_selection_is_fixed_and_rejects_arbitrary_commands() {
        assert_eq!(
            maintenance_task("1"),
            Some(("cleanup-logs", "Clean up stale logs"))
        );
        assert_eq!(
            maintenance_task("2"),
            Some(("db-optimize", "Optimize PostgreSQL tables"))
        );
        assert_eq!(maintenance_task("3"), None);
        assert_eq!(maintenance_task("npm run evil"), None);
    }
}
