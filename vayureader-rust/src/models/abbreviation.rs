use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, FromRow)]
pub struct Abbreviation {
    pub id: Uuid,
    pub abbreviation: String,
    #[serde(rename = "fullForm", alias = "full_form")]
    pub full_form: String,
    #[serde(rename = "createdAt", alias = "created_at")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "updatedAt", alias = "updated_at")]
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewAbbreviation {
    pub abbreviation: String,
    #[serde(rename = "fullForm", alias = "full_form")]
    pub full_form: String,
}

impl NewAbbreviation {
    pub fn normalized_abbreviation(&self) -> Result<String, &'static str> {
        let value = self.abbreviation.trim();
        if value.is_empty()
            || value.len() > 255
            || !value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || " -'.()/".contains(c))
        {
            return Err("abbreviation contains invalid characters");
        }
        Ok(value.to_uppercase())
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        self.normalized_abbreviation()?;
        let form = self.full_form.trim();
        if form.is_empty() || form.len() > 100 {
            return Err("full form must contain 1 to 100 characters");
        }
        if !form
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " -_".contains(c))
        {
            return Err("full form contains invalid characters");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abbreviation_is_normalized_and_form_is_validated() {
        let item = NewAbbreviation {
            abbreviation: " iaf ".into(),
            full_form: "Indian Air Force".into(),
        };
        assert_eq!(item.normalized_abbreviation().unwrap(), "IAF");
        assert!(item.validate().is_ok());
        assert!(
            NewAbbreviation {
                full_form: "".into(),
                ..item.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            NewAbbreviation {
                abbreviation: "bad!".into(),
                ..item
            }
            .validate()
            .is_err()
        );
    }
}
