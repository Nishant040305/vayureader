//! Database entities and pure validation/mapping helpers.

pub mod abbreviation;
pub mod admin;
pub mod audit_log;
mod clickhouse_serde;
pub mod pdf_document;
pub mod user;
pub mod user_audit;
pub mod word;

pub use abbreviation::{Abbreviation, NewAbbreviation};
pub use admin::{Admin, NewAdmin, PERMISSIONS as ADMIN_PERMISSIONS, SafeAdmin};
pub use audit_log::{AdminAction, AuditLog, NewAuditLog, ResourceType};
pub use pdf_document::{NewPdfDocument, PdfDocument};
pub use user::{NewUser, SafeUser, User};
pub use user_audit::{NewUserAudit, UserAction, UserAudit};
pub use word::{NewWord, Word, WordMeaning};
