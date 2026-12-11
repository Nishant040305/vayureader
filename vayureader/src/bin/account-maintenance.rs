#![forbid(unsafe_code)]

#[path = "account-maintenance/cli.rs"]
mod cli;

use cli::{Action, Command, Entity, Identifier};
use serde_json::json;
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{env, error::Error, io, time::Duration};
use vayureader_backend::{
    models::{ADMIN_PERMISSIONS, NewAdmin, NewUser},
    repositories::postgres::{AdminRepository, UserRepository},
    services::auth,
};

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();
    let command = match cli::parse_args(std::env::args().skip(1)) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}\n\n{}", cli::USAGE);
            std::process::exit(2);
        }
    };
    if command == Command::Help {
        println!("{}", cli::USAGE);
        return;
    }

    let url = env::var("POSTGRES_URI")
        .or_else(|_| env::var("DATABASE_URL"))
        .unwrap_or_else(|_| "postgresql://vayureader:vayureader@localhost:5432/vayureader".into());
    let max_connections = env::var("PG_MAX_POOL_SIZE")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(5)
        .clamp(1, 50);
    let pool = match PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(10))
        .connect(&url)
        .await
    {
        Ok(pool) => pool,
        Err(error) => {
            eprintln!("PostgreSQL connection error: {error}");
            std::process::exit(1);
        }
    };
    let result = run(&pool, command).await;
    pool.close().await;
    if let Err(error) = result {
        eprintln!("Account maintenance failed: {error}");
        std::process::exit(1);
    }
}

async fn run(pool: &PgPool, command: Command) -> Result<(), Box<dyn Error>> {
    match command {
        Command::Help => Ok(()),
        Command::CreateSuperAdmin {
            name,
            contact,
            password,
        } => create_super_admin(pool, name, contact, password).await,
        Command::CreateUser { name, phone } => create_user(pool, name, phone).await,
        Command::ManageUsers {
            entity,
            action,
            identifier,
            confirmed: _,
        } => manage_account(pool, entity, action, identifier).await,
        Command::ResetAdminPassword { contact, password } => {
            reset_admin_password(pool, contact, password).await
        }
        Command::SeedAdmin {
            name,
            contact,
            password,
        } => seed_admin(pool, name, contact, password).await,
    }
}

async fn create_super_admin(
    pool: &PgPool,
    name: String,
    contact: String,
    password: String,
) -> Result<(), Box<dyn Error>> {
    let admins = AdminRepository::new(pool.clone());
    let password_hash = auth::hash_password(password).await?;
    if let Some(existing) = admins.find_by_contact(&contact).await? {
        println!("Admin with contact {contact} already exists. Updating...");
        admins
            .promote_existing_admin(existing.id, &all_permissions(), &password_hash)
            .await?
            .ok_or_else(|| not_found("Admin disappeared while updating credentials"))?;
        println!(
            "Updated to Admin with all permissions and new password. Existing tokens were revoked."
        );
        return Ok(());
    }

    let created = admins
        .create(&NewAdmin {
            name,
            contact,
            permissions: all_permissions(),
            created_by: None,
            password_hash,
            is_verified: Some(false),
            security_questions: Some(json!([])),
        })
        .await?;
    println!("\nAdmin created successfully!");
    println!("   Name: {}", created.name);
    println!("   Contact: {}", created.contact);
    println!("\n   Login with contact + password, then complete security setup.");
    Ok(())
}

async fn create_user(pool: &PgPool, name: String, phone: String) -> Result<(), Box<dyn Error>> {
    let users = UserRepository::new(pool.clone());
    if let Some(existing) = users.find_by_phone(&phone).await? {
        println!("\nUser with phone {phone} already exists.");
        println!("   Name: {}", existing.name);
        println!("   ID: {}", existing.id);
        return Ok(());
    }
    let created = users
        .create(&NewUser {
            name,
            phone_number: phone,
            ..NewUser::default()
        })
        .await?;
    println!("\nUser created successfully!");
    println!("   Name: {}", created.name);
    println!("   Phone: {}", created.phone_number);
    println!("   ID: {}", created.id);
    Ok(())
}

async fn manage_account(
    pool: &PgPool,
    entity: Entity,
    action: Action,
    identifier: Identifier,
) -> Result<(), Box<dyn Error>> {
    match entity {
        Entity::User => {
            let users = UserRepository::new(pool.clone());
            let user = match identifier {
                Identifier::Id(id) => users.find_by_id(id).await?,
                Identifier::Contact(phone) => users.find_by_phone(&phone).await?,
                Identifier::Device(device) => users.find_by_device_id(&device).await?,
            };
            let Some(user) = user else {
                println!("user not found for the supplied identifier");
                return Ok(());
            };
            println!("Found user: {} ({})", user.id, user.name);
            match action {
                Action::Delete => {
                    if users.delete(user.id).await? {
                        println!("user deleted successfully.");
                    } else {
                        println!("user was already deleted.");
                    }
                }
                Action::Block | Action::Unblock => {
                    let blocked = action == Action::Block;
                    users
                        .set_blocked_and_revoke_tokens(user.id, blocked)
                        .await?
                        .ok_or_else(|| not_found("User disappeared while changing block status"))?;
                    println!(
                        "User {} successfully; existing tokens were revoked.",
                        if blocked { "blocked" } else { "unblocked" }
                    );
                }
            }
        }
        Entity::Admin => {
            let admins = AdminRepository::new(pool.clone());
            let admin = match identifier {
                Identifier::Id(id) => admins.find_by_id(id).await?,
                Identifier::Contact(contact) => admins.find_by_contact(&contact).await?,
                Identifier::Device(_) => unreachable!("parser rejects admin device identifiers"),
            };
            let Some(admin) = admin else {
                println!("admin not found for the supplied identifier");
                return Ok(());
            };
            println!("Found admin: {} ({})", admin.id, admin.name);
            if action == Action::Delete {
                if admins.delete(admin.id).await? {
                    println!("admin deleted successfully.");
                } else {
                    println!("admin was already deleted.");
                }
            } else {
                println!(
                    "{} not supported for admins (use delete).",
                    if action == Action::Block {
                        "Blocking"
                    } else {
                        "Unblocking"
                    }
                );
            }
        }
    }
    Ok(())
}

async fn reset_admin_password(
    pool: &PgPool,
    contact: String,
    password: String,
) -> Result<(), Box<dyn Error>> {
    let admins = AdminRepository::new(pool.clone());
    let admin = admins
        .find_by_contact(&contact)
        .await?
        .ok_or_else(|| not_found(&format!("No admin found with contact: {contact}")))?;
    let password_hash = auth::hash_password(password).await?;
    admins
        .update_password_and_revoke_tokens(admin.id, &password_hash)
        .await?
        .ok_or_else(|| not_found("Admin disappeared while updating password"))?;
    println!("\nPassword reset successfully for:");
    println!("   Name: {}", admin.name);
    println!("   Contact: {}", admin.contact);
    println!("\n   The admin can now log in with the new password. Existing tokens were revoked.");
    Ok(())
}

async fn seed_admin(
    pool: &PgPool,
    name: String,
    contact: String,
    password: String,
) -> Result<(), Box<dyn Error>> {
    let admins = AdminRepository::new(pool.clone());
    if admins.find_by_contact(&contact).await?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Admin with this contact already exists; seed-admin never overwrites accounts",
        )
        .into());
    }
    let password_hash = auth::hash_password(password).await?;
    let admin = admins
        .create(&NewAdmin {
            name,
            contact,
            password_hash,
            permissions: all_permissions(),
            created_by: Some("System Seed".into()),
            is_verified: Some(false),
            security_questions: Some(json!([])),
        })
        .await?;
    println!("\nSuper Admin Created Successfully!");
    println!("-----------------------------------");
    println!("Name:     {}", admin.name);
    println!("Contact:  {}", admin.contact);
    println!("Password: [HIDDEN]");
    println!("-----------------------------------");
    Ok(())
}

fn all_permissions() -> Vec<String> {
    ADMIN_PERMISSIONS
        .iter()
        .map(|permission| (*permission).to_owned())
        .collect()
}

fn not_found(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, message.to_owned())
}
