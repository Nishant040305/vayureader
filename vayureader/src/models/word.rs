use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WordMeaning {
    pub part_of_speech: Option<String>,
    pub definition: String,
    #[serde(default)]
    pub synonyms: Vec<String>,
    #[serde(default)]
    pub examples: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, FromRow)]
pub struct Word {
    pub id: Uuid,
    pub word: String,
    pub meanings: Value,
    pub synonyms: Option<Vec<String>>,
    pub antonyms: Option<Vec<String>>,
    #[serde(rename = "createdAt", alias = "created_at")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "updatedAt", alias = "updated_at")]
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewWord {
    pub word: String,
    pub meanings: Vec<Value>,
    #[serde(default)]
    pub synonyms: Vec<String>,
    #[serde(default)]
    pub antonyms: Vec<String>,
}

impl NewWord {
    pub fn normalized_word(&self) -> Result<String, &'static str> {
        let word = self.word.trim();
        if word.is_empty() || word.len() > 255 || !valid_word_chars(word) {
            return Err("word contains invalid characters");
        }
        Ok(word.to_uppercase())
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        self.normalized_word()?;
        if self.meanings.is_empty() {
            return Err("at least one meaning is required");
        }
        if self.meanings.iter().any(|meaning| {
            meaning
                .get("definition")
                .and_then(Value::as_str)
                .is_none_or(|definition| definition.trim().is_empty())
        }) {
            return Err("each meaning requires a definition");
        }
        Ok(())
    }
}

pub fn valid_word_chars(value: &str) -> bool {
    value
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || " -'.()/".contains(character))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word() -> NewWord {
        NewWord {
            word: "  hello  ".into(),
            meanings: vec![serde_json::json!({
                "partOfSpeech": "noun",
                "definition": "A greeting",
                "synonyms": [],
                "examples": []
            })],
            synonyms: vec![],
            antonyms: vec![],
        }
    }

    #[test]
    fn normalization_and_meaning_validation_match_dictionary_rules() {
        assert_eq!(word().normalized_word().unwrap(), "HELLO");
        assert!(word().validate().is_ok());
        assert!(
            NewWord {
                meanings: vec![],
                ..word()
            }
            .validate()
            .is_err()
        );
        assert!(
            NewWord {
                word: "bad;word".into(),
                ..word()
            }
            .validate()
            .is_err()
        );
    }
}
